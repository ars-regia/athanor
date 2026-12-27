//! The words of the two notifications, read from the `athanor-update-notify` gettext
//! catalog through `athanor-i18n`.

use crate::i18n::{tr, tr_with};
use crate::notices::{Notice, ACTION_APPLY, ACTION_GO_BACK, ACTION_LATER, ACTION_POSTPONE};

pub fn ready_summary() -> String {
    tr("A system update is ready")
}

pub fn ready_body() -> String {
    tr("It is installed when you restart. Nothing changes until then.")
}

pub fn restart() -> String {
    tr("Restart to update")
}

pub fn later() -> String {
    // TRANSLATORS: a button that puts the update off, not a time.
    tr("Later")
}

pub fn running_summary() -> String {
    tr("The system was updated")
}

pub fn running_body(version: &str, date: &str) -> String {
    tr_with(
        "Version {version} of {date} is now running.",
        "version",
        version,
    )
    .replace("{date}", date)
}

pub fn go_back() -> String {
    tr("Go back to the previous version")
}

pub fn security_title() -> String {
    tr("A security update is ready")
}

pub fn security_body() -> String {
    tr("It installs at the next shutdown or restart. Nothing restarts by itself.")
}

pub fn postpone() -> String {
    tr("Postpone")
}

pub fn postponed_until(time: &str) -> String {
    tr_with(
        "The security update is postponed, at most until {time}; then it installs at the next shutdown or restart.",
        "time",
        time,
    )
}

fn month_name(month: i8) -> String {
    match month {
        1 => tr("January"),
        2 => tr("February"),
        3 => tr("March"),
        4 => tr("April"),
        // TRANSLATORS: the month, not the verb.
        5 => tr("May"),
        6 => tr("June"),
        7 => tr("July"),
        8 => tr("August"),
        9 => tr("September"),
        10 => tr("October"),
        11 => tr("November"),
        12 => tr("December"),
        _ => String::new(),
    }
}

/// "28 October, 14:30" (Italian "28 ottobre, 14:30"), local time. `/etc/localtime` links
/// into `/usr/share/zoneinfo`, which the Landlock ruleset grants.
#[must_use]
pub fn format_time(seconds: i64) -> String {
    let Ok(time) = jiff::Timestamp::from_second(seconds)
        .map(|time| time.to_zoned_datetime(jiff::tz::TimeZone::system()))
    else {
        return String::new();
    };
    format!(
        "{} {}, {}",
        time.day(),
        month_name(time.month()),
        time.strftime("%H:%M")
    )
}

/// The flat (identifier, label, ...) action list a notice is sent with.
#[must_use]
pub fn actions(notice: &Notice) -> Vec<(&'static str, String)> {
    match notice {
        Notice::Ready { .. } => vec![(ACTION_APPLY, restart()), (ACTION_LATER, later())],
        Notice::Running { .. } => vec![(ACTION_GO_BACK, go_back())],
        Notice::Security { until: None, .. } => vec![(ACTION_POSTPONE, postpone())],
        Notice::Security { until: Some(_), .. } | Notice::SecurityApplies { .. } => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_defaults_match_expected_copy() {
        assert_eq!(later(), "Later");
        assert_eq!(restart(), "Restart to update");
        assert_eq!(postpone(), "Postpone");
        assert!(postponed_until("14:30").contains("14:30"));
        assert_eq!(
            running_body("1.0", "2026-10-28"),
            "Version 1.0 of 2026-10-28 is now running."
        );
        let local = jiff::Timestamp::from_second(1_790_604_800)
            .expect("in range")
            .to_zoned_datetime(jiff::tz::TimeZone::system());
        let (day, hour) = (local.day(), local.strftime("%H:%M"));
        assert_eq!(
            format_time(1_790_604_800),
            format!("{day} September, {hour}")
        );
    }
}
