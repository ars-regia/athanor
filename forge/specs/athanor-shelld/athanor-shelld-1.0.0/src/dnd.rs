//! Do not disturb (doc_notification_center.md NC6): in effect while the manual switch is on, or
//! while an automatic source holds and no manual off is held against it. The sources are the
//! schedule of `notifications.conf` (NC5), a fullscreen window the bar reports, and screen
//! sharing, unavailable until step 4 of NC16. A manual action wins until the next automatic
//! change: a manual on, with or without `until`, holds until `until` or until it is turned off;
//! a manual off while sources are active holds until the set of active sources changes.
//!
//! The manual state lives in the state directory (NC3), written through a temporary file and a
//! rename: `do-not-disturb` holding `on` (as before NC6) or `until=<UTC seconds>`, and a held off
//! as `do-not-disturb-held-off`, one source per line, so that a daemon of before NC6, which reads
//! any file named `do-not-disturb` as on, never reads a held off as on. The schedule's line also
//! holds when the window it was held in ends, `schedule until=<UTC seconds>`, so that a hold never
//! reaches into the next window across a restart or a long suspend. Nothing here reads a clock:
//! the caller passes the time, in the local time zone.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use jiff::civil::Time;
use jiff::{SignedDuration, Timestamp, ZonedDateTime};

use crate::rules::{Global, Schedule};

/// The manual switch's file name inside the state directory.
pub const FILE: &str = "do-not-disturb";
/// The held off's file name inside the state directory.
pub const HELD_FILE: &str = "do-not-disturb-held-off";
/// How far ahead an `until` may be: 25 hours, so that "until 08:00" fits on the day a change from
/// summer time adds an hour (NC6).
pub const UNTIL_BOUND: SignedDuration = SignedDuration::from_hours(25);
/// The longest wait between two evaluations when nothing is due: the alarm stays armed, so a
/// set clock is still seen (`crate::clock`).
pub const IDLE: SignedDuration = SignedDuration::from_hours(24);
/// The most bytes read of either file; neither holds more than one short line per source.
const READ_BYTES: u64 = 256;

/// An automatic source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// The daily window of `notifications.conf`.
    Schedule,
    /// A window fullscreen and activated, as the bar reports it.
    Fullscreen,
    /// A capture session of the portal backend.
    ScreenSharing,
}

impl Source {
    /// Every source, in the order of NC8's reasons.
    pub const ALL: [Source; 3] = [Source::Schedule, Source::Fullscreen, Source::ScreenSharing];

    /// The source's name, in the held off's file and in NC8's `reason` and `unavailable`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Source::Schedule => "schedule",
            Source::Fullscreen => "fullscreen",
            Source::ScreenSharing => "screen-sharing",
        }
    }
}

/// Why do not disturb is on (NC8's `reason`); when several hold, the first in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The switch.
    Manual,
    /// An automatic source.
    Auto(Source),
}

impl Reason {
    /// NC8's name of the reason.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Reason::Manual => "manual",
            Reason::Auto(source) => source.name(),
        }
    }
}

/// The manual switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manual {
    /// Off.
    Off,
    /// On, until that time when one is set.
    On(Option<Timestamp>),
}

/// What the daemon knows of fullscreen windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fullscreen {
    /// No bar has reported it, or the one that did is gone: unavailable, `no-bar`.
    NoBar,
    /// The bar reports that it cannot observe it: unavailable, `not-reported`.
    NotObservable,
    /// The bar reports whether a window is fullscreen and activated.
    Observed(bool),
}

/// Why [`Dnd::set_until`] changed nothing.
#[derive(Debug)]
pub enum Refused {
    /// A time already past, or more than [`UNTIL_BOUND`] ahead.
    Invalid(String),
    /// The state could not be kept on disk.
    Io(io::Error),
}

/// A manual off held against the sources active when it was made.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    /// The sources it is held against.
    sources: BTreeSet<Source>,
    /// When the schedule's window it was held in ends; the hold ends then even when a later
    /// window is active by the time it is evaluated again.
    ends: Option<Timestamp>,
}

/// The do-not-disturb state and its files.
#[derive(Debug)]
pub struct Dnd {
    /// The state directory.
    dir: PathBuf,
    /// The switch.
    manual: Manual,
    /// The manual off held, when one is.
    held: Option<Held>,
    /// What the bar last reported. Until a bar reports, after a start or after the last one left,
    /// a held off counts the fullscreen source as unchanged (NC6).
    fullscreen: Fullscreen,
    /// Why it is on, as last evaluated; `None` while off.
    on: Option<Reason>,
    /// The sources last published as unavailable, with why.
    unavailable: Vec<(Source, &'static str)>,
    /// The schedule as last evaluated, `None` before the first evaluation: a held off's end is
    /// computed again when it changes.
    schedule: Option<Schedule>,
}

impl Dnd {
    /// The state kept in `dir`, read at `now`. A `do-not-disturb` holding `on` is on with no end;
    /// holding an `until` already past, off, and the file is removed; holding anything else, an
    /// `until` that does not parse or one more than [`UNTIL_BOUND`] ahead, or a file that cannot
    /// be read, on with no end, with one journal line at warning. Without the switch on, a
    /// `do-not-disturb-held-off` is a held off against the sources it names, an unknown name
    /// skipped with one journal line; one whose window has ended by `now` is removed. Nothing is
    /// in effect until [`Dnd::evaluate`].
    #[must_use]
    pub fn load(dir: PathBuf, now: Timestamp) -> Dnd {
        let manual = match read(&dir.join(FILE)) {
            Ok(None) => Manual::Off,
            Ok(Some(text)) => manual_of(&dir, text.trim(), now),
            Err(err) => {
                tracing::warn!(error = %err, "the do-not-disturb file cannot be read: on with no end");
                Manual::On(None)
            }
        };
        let held = match (manual, read(&dir.join(HELD_FILE))) {
            (Manual::Off, Ok(Some(text))) => {
                let held = held_of(&text);
                if held.ends.is_some_and(|ends| ends <= now) {
                    remove(&dir.join(HELD_FILE));
                    None
                } else {
                    Some(held)
                }
            }
            (Manual::Off, Err(err)) => {
                tracing::warn!(error = %err, "the held do-not-disturb off cannot be read: not held");
                None
            }
            _ => None,
        };
        Dnd {
            dir,
            manual,
            held,
            fullscreen: Fullscreen::NoBar,
            on: None,
            unavailable: Vec::new(),
            schedule: None,
        }
    }

    /// Whether do not disturb is in effect, as last evaluated.
    #[must_use]
    pub fn on(&self) -> bool {
        self.on.is_some()
    }

    /// Why it is on, as last evaluated.
    #[must_use]
    pub fn reason(&self) -> Option<Reason> {
        self.on
    }

    /// The manual switch's end, when it is on with one.
    #[must_use]
    pub fn until(&self) -> Option<Timestamp> {
        match self.manual {
            Manual::On(until) => until,
            Manual::Off => None,
        }
    }

    /// The sources unavailable, with why (NC8's `unavailable`), as last evaluated.
    #[must_use]
    pub fn unavailable(&self) -> &[(Source, &'static str)] {
        &self.unavailable
    }

    /// The bar's report (NC8's `ReportFullscreen`): whether it can observe fullscreen windows,
    /// and whether one is fullscreen and activated. Takes effect at the next evaluation.
    pub fn report_fullscreen(&mut self, available: bool, active: bool) {
        self.fullscreen = if available {
            Fullscreen::Observed(active)
        } else {
            Fullscreen::NotObservable
        };
    }

    /// No bar is connected any more. Takes effect at the next evaluation.
    pub fn bar_gone(&mut self) {
        self.fullscreen = Fullscreen::NoBar;
    }

    /// The sources active at `now` under `global`'s schedule and triggers.
    fn active(&self, global: &Global, now: &ZonedDateTime) -> BTreeSet<Source> {
        let mut active = BTreeSet::new();
        if global.schedule.on && in_window(&global.schedule, now) {
            active.insert(Source::Schedule);
        }
        if global.fullscreen && self.fullscreen == Fullscreen::Observed(true) {
            active.insert(Source::Fullscreen);
        }
        // Screen sharing is never observed before step 4 of NC16 (PT10's `CaptureSessions`).
        active
    }

    /// Evaluates the state at `now`, which carries the local time zone, and returns when it must
    /// be evaluated again: the manual `until`, the schedule's next edge, or [`IDLE`] from now.
    ///
    /// An `until` that has passed turns the switch off and removes its file; a held off whose
    /// sources are no longer the active ones, or whose window has ended, ends, and its file is
    /// removed. A removal that fails
    /// is logged: the state in memory changes all the same, and a start removes an expired
    /// `until` again. A change of the unavailable sources is logged, one line each.
    ///
    /// A schedule edited since the last evaluation that is still active leaves the set of active
    /// sources unchanged (NC6): a held off against it stays, its end computed again from the new
    /// schedule and written to its file. A write that fails is logged; the hold then ends at its
    /// old end after a restart.
    pub fn evaluate(&mut self, global: &Global, now: &ZonedDateTime) -> Timestamp {
        let at = now.timestamp();
        if matches!(self.manual, Manual::On(Some(until)) if at >= until) {
            self.manual = Manual::Off;
            remove(&self.dir.join(FILE));
        }
        let active = self.active(global, now);
        let edited = self.schedule.is_some_and(|last| last != global.schedule);
        self.schedule = Some(global.schedule);
        let held = self.held.as_mut().filter(|held| {
            edited && active.contains(&Source::Schedule) && held.sources.contains(&Source::Schedule)
        });
        if let Some(held) = held {
            held.ends = next_at(&[global.schedule.to], now);
            if let Err(err) =
                athanor_layout::atomic::write_atomically(&self.dir.join(HELD_FILE), &held.text())
            {
                tracing::warn!(error = %err, "the new end of the held do-not-disturb off cannot be written: after a restart it ends at the old one");
            }
        }
        if let Some(held) = &self.held {
            let mut seen = active.clone();
            if self.fullscreen == Fullscreen::NoBar {
                seen.remove(&Source::Fullscreen);
                if held.sources.contains(&Source::Fullscreen) {
                    seen.insert(Source::Fullscreen);
                }
            }
            if seen != held.sources || held.ends.is_some_and(|ends| at >= ends) {
                self.held = None;
                remove(&self.dir.join(HELD_FILE));
            }
        }
        self.on = match (self.manual, &self.held) {
            (Manual::On(_), _) => Some(Reason::Manual),
            (Manual::Off, Some(_)) => None,
            (Manual::Off, None) => active.first().map(|source| Reason::Auto(*source)),
        };
        self.publish_unavailable(global);
        let until = self.until().filter(|until| *until > at);
        let ends = self.held.as_ref().and_then(|held| held.ends);
        let edge = global
            .schedule
            .on
            .then(|| next_at(&[global.schedule.from, global.schedule.to], now))
            .flatten();
        [until, ends, edge]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or_else(|| at.checked_add(IDLE).unwrap_or(at))
    }

    /// Records the unavailable sources, logging each one that became unavailable or changed why.
    fn publish_unavailable(&mut self, global: &Global) {
        let mut unavailable = Vec::new();
        match self.fullscreen {
            Fullscreen::NoBar => unavailable.push((Source::Fullscreen, "no-bar")),
            Fullscreen::NotObservable => unavailable.push((Source::Fullscreen, "not-reported")),
            Fullscreen::Observed(_) => {}
        }
        unavailable.push((Source::ScreenSharing, "no-portal"));
        for (source, why) in &unavailable {
            if !self.unavailable.contains(&(*source, *why)) {
                let enabled = match source {
                    Source::Fullscreen => global.fullscreen,
                    Source::ScreenSharing => global.screen_sharing,
                    Source::Schedule => global.schedule.on,
                };
                tracing::info!(
                    trigger = source.name(),
                    reason = why,
                    enabled,
                    "a do-not-disturb trigger is unavailable"
                );
            }
        }
        self.unavailable = unavailable;
    }

    /// Turns the switch on with no end, or off. An off while sources are active is held against
    /// them. The state in memory changes only once it is kept on disk; [`Dnd::evaluate`] then
    /// brings it into effect.
    ///
    /// # Errors
    ///
    /// When the file of the new state cannot be written or the old one removed; nothing changes
    /// in memory then.
    pub fn set(&mut self, on: bool, global: &Global, now: &ZonedDateTime) -> io::Result<()> {
        if on {
            athanor_layout::atomic::write_atomically(&self.dir.join(FILE), "on\n")?;
            remove(&self.dir.join(HELD_FILE));
            self.manual = Manual::On(None);
            self.held = None;
            return Ok(());
        }
        let active = self.active(global, now);
        if active.is_empty() {
            remove_existing(&self.dir.join(FILE))?;
            remove(&self.dir.join(HELD_FILE));
            self.held = None;
        } else {
            let ends = active
                .contains(&Source::Schedule)
                .then(|| next_at(&[global.schedule.to], now))
                .flatten();
            let held = Held {
                sources: active,
                ends,
            };
            // The held off first: a failure between the two leaves both files, read as on, the
            // state in memory still.
            athanor_layout::atomic::write_atomically(&self.dir.join(HELD_FILE), &held.text())?;
            remove_existing(&self.dir.join(FILE))?;
            self.held = Some(held);
        }
        self.manual = Manual::Off;
        Ok(())
    }

    /// Turns the switch on until `until` (NC8's `SetDoNotDisturbUntil`).
    ///
    /// # Errors
    ///
    /// [`Refused::Invalid`] for a time already past at `now` or more than [`UNTIL_BOUND`] ahead,
    /// [`Refused::Io`] when the file cannot be written; nothing changes then.
    pub fn set_until(&mut self, until: Timestamp, now: Timestamp) -> Result<(), Refused> {
        let latest = now
            .checked_add(UNTIL_BOUND)
            .map_err(|err| Refused::Invalid(err.to_string()))?;
        if until <= now || until > latest {
            return Err(Refused::Invalid(format!(
                "{until} is not after {now} and within 25 hours of it"
            )));
        }
        let text = format!("until={}\n", until.as_second());
        athanor_layout::atomic::write_atomically(&self.dir.join(FILE), &text)
            .map_err(Refused::Io)?;
        remove(&self.dir.join(HELD_FILE));
        self.manual = Manual::On(Some(until));
        self.held = None;
        Ok(())
    }
}

/// The switch a `do-not-disturb` holding `text` stands for, read at `now`; an `until` already
/// past removes the file.
fn manual_of(dir: &Path, text: &str, now: Timestamp) -> Manual {
    if text == "on" {
        return Manual::On(None);
    }
    let until = text
        .strip_prefix("until=")
        .and_then(|seconds| seconds.parse::<i64>().ok())
        .and_then(|seconds| Timestamp::from_second(seconds).ok());
    let latest = now.checked_add(UNTIL_BOUND).unwrap_or(now);
    match until {
        Some(until) if until <= now => {
            remove(&dir.join(FILE));
            Manual::Off
        }
        Some(until) if until <= latest => Manual::On(Some(until)),
        Some(_) => {
            tracing::warn!("the do-not-disturb end is more than 25 hours ahead: on with no end");
            Manual::On(None)
        }
        None => {
            tracing::warn!(
                text,
                "the do-not-disturb file is not understood: on with no end"
            );
            Manual::On(None)
        }
    }
}

impl Held {
    /// What [`held_of`] reads back: one source per line, the schedule's with
    /// `until=<UTC seconds>` when it has an end.
    fn text(&self) -> String {
        self.sources
            .iter()
            .map(|source| match (source, self.ends) {
                (Source::Schedule, Some(ends)) => {
                    format!("{} until={}\n", source.name(), ends.as_second())
                }
                _ => format!("{}\n", source.name()),
            })
            .collect()
    }
}

/// The held off `text` records: one source per line, the schedule's with `until=<UTC seconds>`,
/// when its window ends. An unknown line is skipped with one journal line.
fn held_of(text: &str) -> Held {
    let mut held = Held {
        sources: BTreeSet::new(),
        ends: None,
    };
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (name, until) = match line.split_once(' ') {
            Some((name, rest)) => (name, Some(rest)),
            None => (line, None),
        };
        let source = Source::ALL.into_iter().find(|s| s.name() == name);
        let ends = until
            .and_then(|rest| rest.strip_prefix("until="))
            .and_then(|seconds| seconds.parse::<i64>().ok())
            .and_then(|seconds| Timestamp::from_second(seconds).ok());
        match (source, until, ends) {
            (Some(source), None, _) => {
                held.sources.insert(source);
            }
            (Some(Source::Schedule), Some(_), Some(ends)) => {
                held.sources.insert(Source::Schedule);
                held.ends = Some(ends);
            }
            _ => tracing::warn!(
                line,
                "an unknown line in the held do-not-disturb off is skipped"
            ),
        }
    }
    held
}

/// The first [`READ_BYTES`] of `path` as text; `Ok(None)` when it does not exist. As for the
/// rules, a link or anything but a regular file is refused (`crate::rules::open_regular`).
fn read(path: &Path) -> io::Result<Option<String>> {
    let Some(file) = crate::rules::open_regular(path)? else {
        return Ok(None);
    };
    let mut text = String::new();
    file.take(READ_BYTES).read_to_string(&mut text)?;
    Ok(Some(text))
}

/// Removes `path`; one already absent is fine.
fn remove_existing(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// [`remove_existing`], a failure logged.
fn remove(path: &Path) {
    if let Err(err) = remove_existing(path) {
        tracing::warn!(file = %path.display(), error = %err, "cannot remove a do-not-disturb file");
    }
}

/// Whether `now` lies in the schedule's window: from `from` to `to` in local time, crossing
/// midnight when `to` is earlier, and belonging to the day on which it starts.
#[must_use]
pub fn in_window(schedule: &Schedule, now: &ZonedDateTime) -> bool {
    let (time, day) = (now.time(), now.weekday());
    if schedule.from < schedule.to {
        return schedule.days.has(day) && schedule.from <= time && time < schedule.to;
    }
    (schedule.days.has(day) && time >= schedule.from)
        || (schedule.days.has(day.previous()) && time < schedule.to)
}

/// The first instant after `now` at which the local time is one of `times`, today or tomorrow:
/// the schedule's next edge, or with its `to` alone the end of the window `now` is in. An edge
/// on a day not chosen is returned too: evaluating there changes nothing.
fn next_at(times: &[Time], now: &ZonedDateTime) -> Option<Timestamp> {
    let today = now.date();
    let at = now.timestamp();
    [Some(today), today.tomorrow().ok()]
        .into_iter()
        .flatten()
        .flat_map(|date| times.iter().map(move |time| date.to_datetime(*time)))
        .filter_map(|local| local.to_zoned_datetime(now.time_zone().clone()).ok())
        .map(|zoned| zoned.timestamp())
        .filter(|edge| *edge > at)
        .min()
}

#[cfg(test)]
mod tests {
    use jiff::civil::{date, Time, Weekday};
    use jiff::tz::{offset, TimeZone};

    use super::*;
    use crate::rules::Days;

    /// A state directory of its own for each test, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir()
                .join(format!("athanor-shelld-dnd-{name}-{}", std::process::id()));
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

    /// December 2026: the 14th is a Monday.
    fn at(day: i8, hour: i8, minute: i8, tz: &TimeZone) -> ZonedDateTime {
        date(2026, 12, day)
            .at(hour, minute, 0, 0)
            .to_zoned_datetime(tz.clone())
            .expect("a local time")
    }

    fn utc() -> TimeZone {
        TimeZone::fixed(offset(0))
    }

    /// 22:00 to 07:00 on the days given, the schedule on, the triggers at their defaults.
    fn night(days: &str) -> Global {
        let mut global = Global::default();
        global.schedule.on = true;
        global.schedule.days = Days::parse(days).expect("days");
        global
    }

    const EVERY_DAY: &str = "mon,tue,wed,thu,fri,sat,sun";

    #[test]
    fn a_window_across_midnight_belongs_to_the_day_it_starts() {
        let tz = utc();
        assert_eq!(at(18, 0, 0, &tz).weekday(), Weekday::Friday);
        // Fridays only: Friday 23:00 and Saturday 06:59 are in; Saturday 23:00 and Friday
        // 06:59, the end of Thursday's night, are out.
        let schedule = night("fri").schedule;
        assert!(in_window(&schedule, &at(18, 23, 0, &tz)));
        assert!(in_window(&schedule, &at(19, 6, 59, &tz)));
        assert!(!in_window(&schedule, &at(19, 7, 0, &tz)));
        assert!(!in_window(&schedule, &at(19, 23, 0, &tz)));
        assert!(!in_window(&schedule, &at(18, 6, 59, &tz)));
        assert!(!in_window(&schedule, &at(18, 21, 59, &tz)));
        // A window within one day.
        let mut day = schedule;
        (day.from, day.to) = (Time::constant(9, 0, 0, 0), Time::constant(17, 0, 0, 0));
        assert!(in_window(&day, &at(18, 9, 0, &tz)));
        assert!(!in_window(&day, &at(18, 17, 0, &tz)));
        assert!(!in_window(&day, &at(19, 12, 0, &tz)));
    }

    #[test]
    fn the_schedule_turns_on_and_off_at_its_edges_and_says_when_to_look_again() {
        let dir = Scratch::new("schedule");
        let tz = utc();
        let global = night(EVERY_DAY);
        let mut dnd = Dnd::load(dir.0.clone(), at(14, 21, 0, &tz).timestamp());
        let next = dnd.evaluate(&global, &at(14, 21, 0, &tz));
        assert!(!dnd.on());
        assert_eq!(next, at(14, 22, 0, &tz).timestamp());
        let next = dnd.evaluate(&global, &at(14, 22, 0, &tz));
        assert_eq!(dnd.reason(), Some(Reason::Auto(Source::Schedule)));
        assert_eq!(next, at(15, 7, 0, &tz).timestamp());
        dnd.evaluate(&global, &at(15, 7, 0, &tz));
        assert!(!dnd.on());
        // With the schedule off, nothing is due before a day has passed.
        let next = dnd.evaluate(&Global::default(), &at(15, 7, 0, &tz));
        assert_eq!(next, at(16, 7, 0, &tz).timestamp());
    }

    /// NC6's first example: turned off at 23:00 inside a 22:00 to 07:00 window, do not disturb
    /// stays off until 07:00, and the next night's window turns it on again.
    #[test]
    fn a_manual_off_inside_the_window_holds_until_the_window_ends() {
        let dir = Scratch::new("held-schedule");
        let tz = utc();
        let global = night(EVERY_DAY);
        let mut dnd = Dnd::load(dir.0.clone(), at(14, 23, 0, &tz).timestamp());
        dnd.evaluate(&global, &at(14, 23, 0, &tz));
        assert!(dnd.on());
        dnd.set(false, &global, &at(14, 23, 0, &tz)).expect("off");
        dnd.evaluate(&global, &at(14, 23, 0, &tz));
        assert!(!dnd.on());
        assert_eq!(
            fs::read_to_string(dir.0.join(HELD_FILE)).expect("held"),
            format!(
                "schedule until={}\n",
                at(15, 7, 0, &tz).timestamp().as_second()
            )
        );
        assert!(!dir.0.join(FILE).exists());
        dnd.evaluate(&global, &at(15, 3, 0, &tz));
        assert!(!dnd.on(), "held through the night");
        dnd.evaluate(&global, &at(15, 7, 0, &tz));
        assert!(!dnd.on());
        assert!(!dir.0.join(HELD_FILE).exists(), "the hold ended at 07:00");
        dnd.evaluate(&global, &at(15, 22, 0, &tz));
        assert_eq!(dnd.reason(), Some(Reason::Auto(Source::Schedule)));
    }

    /// NC6: a schedule edited during a hold that keeps the window active leaves the set of active
    /// sources unchanged, so the hold stays and ends with the new window, on disk as well; an
    /// edit that ends the window ends the hold.
    #[test]
    fn a_schedule_edited_during_a_hold_moves_its_end() {
        let dir = Scratch::new("held-edited");
        let tz = utc();
        let global = night(EVERY_DAY);
        let mut dnd = Dnd::load(dir.0.clone(), at(14, 23, 0, &tz).timestamp());
        dnd.evaluate(&global, &at(14, 23, 0, &tz));
        dnd.set(false, &global, &at(14, 23, 0, &tz)).expect("off");
        dnd.evaluate(&global, &at(14, 23, 0, &tz));
        // 22:00 to 09:00 from 23:30: still in the window, now ending at 09:00.
        let mut later = global;
        later.schedule.to = Time::constant(9, 0, 0, 0);
        let next = dnd.evaluate(&later, &at(14, 23, 30, &tz));
        assert!(!dnd.on(), "the hold stays");
        assert_eq!(next, at(15, 9, 0, &tz).timestamp());
        assert_eq!(
            fs::read_to_string(dir.0.join(HELD_FILE)).expect("held"),
            format!(
                "schedule until={}\n",
                at(15, 9, 0, &tz).timestamp().as_second()
            )
        );
        dnd.evaluate(&later, &at(15, 8, 0, &tz));
        assert!(!dnd.on(), "held past the old end");
        dnd.evaluate(&later, &at(15, 9, 0, &tz));
        assert!(
            !dir.0.join(HELD_FILE).exists(),
            "the hold ended with the new window"
        );
        // An edit that ends the window ends the hold.
        let dir = Scratch::new("held-edited-out");
        let mut dnd = Dnd::load(dir.0.clone(), at(14, 23, 0, &tz).timestamp());
        dnd.evaluate(&global, &at(14, 23, 0, &tz));
        dnd.set(false, &global, &at(14, 23, 0, &tz)).expect("off");
        dnd.evaluate(&global, &at(14, 23, 0, &tz));
        let mut earlier = global;
        earlier.schedule.to = Time::constant(23, 15, 0, 0);
        dnd.evaluate(&earlier, &at(14, 23, 30, &tz));
        assert!(
            !dir.0.join(HELD_FILE).exists(),
            "out of the window: the hold ended"
        );
        assert!(!dnd.on());
    }

    /// A manual off held in Monday night's window ends with that window, even when nothing
    /// evaluates it before Tuesday night's: across a restart, and across a suspend.
    #[test]
    fn a_held_off_never_reaches_into_the_next_window() {
        let tz = utc();
        let global = night(EVERY_DAY);
        let held_at = |name: &str| {
            let dir = Scratch::new(name);
            let mut dnd = Dnd::load(dir.0.clone(), at(14, 23, 0, &tz).timestamp());
            dnd.evaluate(&global, &at(14, 23, 0, &tz));
            dnd.set(false, &global, &at(14, 23, 0, &tz)).expect("off");
            assert_eq!(
                dnd.evaluate(&global, &at(14, 23, 0, &tz)),
                at(15, 7, 0, &tz).timestamp(),
                "due again when the window ends"
            );
            assert!(!dnd.on());
            (dir, dnd)
        };
        // Shut down at 23:00 on Monday, started at 22:30 on Tuesday.
        let (dir, _) = held_at("held-restart");
        let mut started = Dnd::load(dir.0.clone(), at(15, 22, 30, &tz).timestamp());
        assert!(!dir.0.join(HELD_FILE).exists(), "removed at start");
        started.evaluate(&global, &at(15, 22, 30, &tz));
        assert_eq!(started.reason(), Some(Reason::Auto(Source::Schedule)));
        // Suspended at 23:00 on Monday, resumed at 22:30 on Tuesday.
        let (dir, mut resumed) = held_at("held-suspend");
        resumed.evaluate(&global, &at(15, 22, 30, &tz));
        assert_eq!(resumed.reason(), Some(Reason::Auto(Source::Schedule)));
        assert!(!dir.0.join(HELD_FILE).exists());
        // Started within the same night, the hold stays.
        let (dir, _) = held_at("held-same-night");
        let mut again = Dnd::load(dir.0.clone(), at(15, 2, 0, &tz).timestamp());
        again.evaluate(&global, &at(15, 2, 0, &tz));
        assert!(!again.on());
    }

    /// NC6's second example: turned off during a fullscreen video, it stays off until the video
    /// ends; after a restart of the daemon or of the bar, the bar's first report does not end a
    /// hold on its own.
    #[test]
    fn a_manual_off_during_fullscreen_holds_until_it_ends() {
        let dir = Scratch::new("held-fullscreen");
        let tz = utc();
        let global = Global::default();
        let now = at(14, 12, 0, &tz);
        let mut dnd = Dnd::load(dir.0.clone(), now.timestamp());
        dnd.report_fullscreen(true, true);
        dnd.evaluate(&global, &now);
        assert_eq!(dnd.reason(), Some(Reason::Auto(Source::Fullscreen)));
        dnd.set(false, &global, &now).expect("off");
        dnd.evaluate(&global, &now);
        assert!(!dnd.on());
        // A restart of the daemon: no report yet, so the fullscreen source counts as unchanged.
        let mut again = Dnd::load(dir.0.clone(), now.timestamp());
        again.evaluate(&global, &now);
        assert!(!again.on());
        assert!(dir.0.join(HELD_FILE).exists());
        again.report_fullscreen(true, true);
        again.evaluate(&global, &now);
        assert!(!again.on(), "still the same video");
        // The bar restarts during the video.
        again.bar_gone();
        again.evaluate(&global, &now);
        assert!(!again.on());
        assert!(dir.0.join(HELD_FILE).exists(), "held without a bar");
        again.report_fullscreen(true, true);
        again.evaluate(&global, &now);
        assert!(!again.on(), "still the same video after the bar's restart");
        again.report_fullscreen(true, false);
        again.evaluate(&global, &now);
        assert!(!again.on());
        assert!(!dir.0.join(HELD_FILE).exists());
        again.report_fullscreen(true, true);
        again.evaluate(&global, &now);
        assert_eq!(again.reason(), Some(Reason::Auto(Source::Fullscreen)));
    }

    #[test]
    fn a_manual_on_wins_over_every_automatic_change_until_it_ends() {
        let dir = Scratch::new("until");
        let tz = utc();
        let global = night("mon");
        let now = at(14, 21, 0, &tz);
        let mut dnd = Dnd::load(dir.0.clone(), now.timestamp());
        let until = at(14, 23, 30, &tz).timestamp();
        dnd.set_until(until, now.timestamp()).expect("until");
        assert_eq!(
            fs::read_to_string(dir.0.join(FILE)).expect("file"),
            format!("until={}\n", until.as_second())
        );
        assert_eq!(dnd.evaluate(&global, &now), at(14, 22, 0, &tz).timestamp());
        assert_eq!(dnd.reason(), Some(Reason::Manual));
        assert_eq!(dnd.evaluate(&global, &at(14, 22, 0, &tz)), until);
        assert_eq!(dnd.reason(), Some(Reason::Manual));
        dnd.evaluate(&global, &at(14, 23, 30, &tz));
        assert_eq!(
            dnd.reason(),
            Some(Reason::Auto(Source::Schedule)),
            "until ended"
        );
        assert!(!dir.0.join(FILE).exists(), "an expired until is removed");
        // Past, or more than 25 hours ahead, is refused and changes nothing.
        for bad in [now.timestamp(), at(15, 22, 1, &tz).timestamp()] {
            assert!(matches!(
                dnd.set_until(bad, now.timestamp()),
                Err(Refused::Invalid(_))
            ));
        }
        assert!(!dir.0.join(FILE).exists());
        dnd.set_until(at(15, 22, 0, &tz).timestamp(), now.timestamp())
            .expect("25 hours");
        // A manual on with no end holds through the schedule's end.
        dnd.set(true, &global, &now).expect("on");
        dnd.evaluate(&global, &at(15, 8, 0, &tz));
        assert_eq!(dnd.reason(), Some(Reason::Manual));
        assert_eq!(fs::read_to_string(dir.0.join(FILE)).expect("file"), "on\n");
    }

    /// A set clock, a resume and a time-zone change all come down to an evaluation at the new
    /// local time, which the daemon makes when the alarm reports `ClockSet`, logind
    /// `PrepareForSleep(false)` or timedated a new `Timezone` (`crate::clock`).
    #[test]
    fn a_set_clock_a_resume_and_a_new_time_zone_are_evaluated_as_they_are() {
        let dir = Scratch::new("events");
        let home = TimeZone::fixed(offset(1));
        let global = night(EVERY_DAY);
        let mut dnd = Dnd::load(dir.0.clone(), at(14, 20, 0, &home).timestamp());
        dnd.evaluate(&global, &at(14, 20, 0, &home));
        assert!(!dnd.on());
        // The clock is set forward to 23:00.
        dnd.evaluate(&global, &at(14, 23, 0, &home));
        assert!(dnd.on());
        // A night with the lid closed: resumed at 08:00.
        dnd.evaluate(&global, &at(15, 8, 0, &home));
        assert!(!dnd.on());
        // 14:30 at home is 22:30 in a zone eight hours ahead, inside its window.
        let away = TimeZone::fixed(offset(9));
        let instant = at(15, 14, 30, &home).timestamp();
        dnd.evaluate(&global, &instant.to_zoned_datetime(away));
        assert!(dnd.on());
        dnd.evaluate(&global, &instant.to_zoned_datetime(home));
        assert!(!dnd.on());
    }

    #[test]
    fn fullscreen_is_unavailable_until_reported_and_screen_sharing_until_the_portal() {
        let dir = Scratch::new("unavailable");
        let tz = utc();
        let now = at(14, 12, 0, &tz);
        let mut dnd = Dnd::load(dir.0.clone(), now.timestamp());
        dnd.evaluate(&Global::default(), &now);
        assert_eq!(
            dnd.unavailable(),
            [
                (Source::Fullscreen, "no-bar"),
                (Source::ScreenSharing, "no-portal")
            ]
        );
        dnd.report_fullscreen(false, true);
        dnd.evaluate(&Global::default(), &now);
        assert!(!dnd.on(), "an unobservable source is never active");
        assert_eq!(
            dnd.unavailable().first(),
            Some(&(Source::Fullscreen, "not-reported"))
        );
        dnd.report_fullscreen(true, true);
        dnd.evaluate(&Global::default(), &now);
        assert_eq!(dnd.unavailable(), [(Source::ScreenSharing, "no-portal")]);
        assert!(dnd.on());
        // The trigger turned off in Settings.
        let off = Global {
            fullscreen: false,
            ..Global::default()
        };
        dnd.evaluate(&off, &now);
        assert!(!dnd.on());
        dnd.bar_gone();
        dnd.evaluate(&Global::default(), &now);
        assert!(!dnd.on());
        assert_eq!(
            dnd.unavailable().first(),
            Some(&(Source::Fullscreen, "no-bar"))
        );
    }

    /// CC7's file as today's daemon writes it, and the forms NC6 adds, read at a start.
    #[test]
    fn the_files_of_before_and_after_read_as_nc6_says() {
        let dir = Scratch::new("files");
        let now = Timestamp::from_second(1_800_000_000).expect("now");
        let load = |text: &str| {
            fs::write(dir.0.join(FILE), text).expect("write");
            Dnd::load(dir.0.clone(), now)
        };
        assert_eq!(load("on\n").manual, Manual::On(None));
        let soon = now
            .checked_add(SignedDuration::from_hours(1))
            .expect("soon");
        assert_eq!(
            load(&format!("until={}\n", soon.as_second())).manual,
            Manual::On(Some(soon))
        );
        assert_eq!(
            load(&format!("until={}\n", now.as_second() - 1)).manual,
            Manual::Off
        );
        assert!(
            !dir.0.join(FILE).exists(),
            "a past until is removed at start"
        );
        let far = now.as_second() + 25 * 3600 + 1;
        assert_eq!(load(&format!("until={far}\n")).manual, Manual::On(None));
        assert_eq!(load("until=soon\n").manual, Manual::On(None));
        assert_eq!(load("garbage").manual, Manual::On(None));
        assert_eq!(load("").manual, Manual::On(None));
        fs::remove_file(dir.0.join(FILE)).expect("rm");
        fs::write(
            dir.0.join(HELD_FILE),
            "fullscreen\nwhat\nschedule until=soon\n",
        )
        .expect("write");
        let held = Dnd::load(dir.0.clone(), now);
        assert_eq!(held.manual, Manual::Off);
        assert_eq!(
            held.held.map(|held| held.sources),
            Some(BTreeSet::from([Source::Fullscreen]))
        );
    }

    /// NC5 and NC6 together: whichever source turned do not disturb on, it ends a popup the
    /// same way, but a critical one's and one whose proven sender's rule bypasses it.
    #[test]
    fn every_source_of_do_not_disturb_ends_popups_alike() {
        use crate::rules::{decide, Rule};
        use crate::store::{popup_ms_left, tests::content, Notification, Urgency};

        let dir = Scratch::new("sources");
        let tz = utc();
        let night = night(EVERY_DAY);
        let (day, late) = (at(14, 12, 0, &tz), at(14, 23, 0, &tz));
        let mut states: Vec<(&str, Dnd, &Global, ZonedDateTime)> = Vec::new();
        let off = Dnd::load(dir.0.join("off"), day.timestamp());
        states.push(("off", off, &night, day.clone()));
        fs::create_dir_all(dir.0.join("manual")).expect("mkdir");
        let mut manual = Dnd::load(dir.0.join("manual"), day.timestamp());
        manual.set(true, &night, &day).expect("on");
        states.push(("manual", manual, &night, day.clone()));
        let schedule = Dnd::load(dir.0.join("schedule"), late.timestamp());
        states.push(("schedule", schedule, &night, late.clone()));
        let mut fullscreen = Dnd::load(dir.0.join("fullscreen"), day.timestamp());
        fullscreen.report_fullscreen(true, true);
        states.push(("fullscreen", fullscreen, &night, day.clone()));
        for (name, mut dnd, global, now) in states {
            dnd.evaluate(global, &now);
            assert_eq!(dnd.on(), name != "off", "{name}");
            for bits in 0u8..8 {
                let (proven, bypass, critical) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
                let rule = Rule {
                    bypass_dnd: bypass,
                    ..Rule::default()
                };
                let urgency = if critical {
                    Urgency::Critical
                } else {
                    Urgency::Normal
                };
                let decision = decide(proven, rule, global, urgency, -1);
                let mut held = content("x", urgency, decision.timeout_ms);
                held.bypass_dnd = decision.bypass_dnd;
                let notification = Notification {
                    id: 1,
                    arrived_ms: 0,
                    content: held,
                };
                let expected = match () {
                    () if critical => u32::MAX,
                    () if dnd.on() && !(proven && bypass) => 0,
                    () => 5_000,
                };
                assert_eq!(
                    popup_ms_left(&notification, 0, dnd.on()),
                    expected,
                    "{name} {bits:03b}"
                );
            }
        }
    }

    #[test]
    fn a_change_that_cannot_be_kept_changes_nothing() {
        let dir = Scratch::new("unwritable");
        let tz = utc();
        let now = at(14, 12, 0, &tz);
        let mut dnd = Dnd::load(dir.0.join("missing"), now.timestamp());
        assert!(dnd.set(true, &Global::default(), &now).is_err());
        assert!(matches!(
            dnd.set_until(at(14, 13, 0, &tz).timestamp(), now.timestamp()),
            Err(Refused::Io(_))
        ));
        dnd.evaluate(&Global::default(), &now);
        assert!(!dnd.on());
    }
}
