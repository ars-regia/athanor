//! Night light's manual schedule (doc_own_stack.md decision 37, `doc_settings.md` SE24): the
//! colour temperature to send athanor-sulphur through `Client::set_night_light` for the setting
//! and the time of day. The compositor knows neither: it draws what the bar sends.

/// Night light off: the image unchanged.
pub const NEUTRAL: u32 = 6500;
/// The warmest temperature athanor-sulphur draws.
pub const WARMEST: u32 = 2500;
/// The minutes of a day.
const DAY: u16 = 24 * 60;
/// How far ahead an `until` may lie: a later one is read as none (SD3).
const HORIZON: i64 = 48 * 60 * 60;

/// The setting: whether night light is on, its temperature in kelvin, and the manual schedule,
/// each end in minutes after local midnight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting {
    /// Whether night light is on.
    pub enabled: bool,
    /// The colour temperature in kelvin while it is on, clamped to `WARMEST` to `NEUTRAL`.
    pub temperature: u32,
    /// The schedule's start, in minutes after local midnight, inside it.
    pub from: u16,
    /// The schedule's end, in minutes after local midnight, outside it unless it equals `from`,
    /// when the schedule runs all day.
    pub to: u16,
    /// Until this instant, in seconds since the Unix epoch, the opposite of what the schedule
    /// shows (the control center's tile); 0 is none.
    pub until: i64,
}

impl Default for Setting {
    /// The schema's defaults (`org.athanor.desktop.night-light`): off, 4000 K, 20:00 to 06:00.
    fn default() -> Setting {
        Setting {
            enabled: false,
            temperature: 4000,
            from: 20 * 60,
            to: 6 * 60,
            until: 0,
        }
    }
}

/// The instant a temperature is wanted at: the Unix time, and the local minute after midnight
/// it falls on, which the caller reads in its time zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    /// Seconds since the Unix epoch.
    pub epoch: i64,
    /// Minutes after local midnight.
    pub minute: u16,
}

/// The temperature to send at `now`, minutes after local midnight: the setting's, clamped to
/// `WARMEST` to `NEUTRAL`, while night light is on and `now` is inside the schedule, else
/// `NEUTRAL`. A schedule whose `from` is after its `to` runs past midnight, and one whose ends are
/// equal runs all day. A minute past the day's last is read modulo a day.
pub fn shown(setting: &Setting, now: u16) -> u32 {
    let (from, to, now) = (setting.from % DAY, setting.to % DAY, now % DAY);
    let inside = match from.cmp(&to) {
        std::cmp::Ordering::Less => (from..to).contains(&now),
        std::cmp::Ordering::Greater => now >= from || now < to,
        std::cmp::Ordering::Equal => true,
    };
    if setting.enabled && inside {
        setting.temperature.clamp(WARMEST, NEUTRAL)
    } else {
        NEUTRAL
    }
}

/// The temperature to send at `now`: what [`shown`] gives for the schedule, turned over while
/// `now` is before the setting's `until`. An `until` more than 48 hours ahead is none, so a
/// clock that was far behind when it was written cannot hold the screen for days.
pub fn shown_at(setting: &Setting, now: Now) -> u32 {
    let schedule = shown(setting, now.minute);
    let held = setting.until > now.epoch && setting.until.saturating_sub(now.epoch) <= HORIZON;
    match (held, schedule == NEUTRAL) {
        (false, _) => schedule,
        (true, true) => setting.temperature.clamp(WARMEST, NEUTRAL),
        (true, false) => NEUTRAL,
    }
}

/// The `until` a press of the control center's tile writes: it turns over what is shown at
/// `now`. 0 when the schedule alone already gives the new state; else the schedule's next
/// change, the next `from` or `to` whichever comes first (the next `from` when they are equal)
/// while night light is enabled, and the next `to` while it is not.
// shortcut: the boundary is `now` plus whole minutes, so a change of the clock's offset
// between now and then (daylight saving) leaves it an hour off; the tile is pressed again.
pub fn turn_over(setting: &Setting, now: Now) -> i64 {
    let on_now = shown_at(setting, now) != NEUTRAL;
    let schedule_on = shown(setting, now.minute) != NEUTRAL;
    if schedule_on == !on_now {
        return 0;
    }
    let (from, to) = (setting.from % DAY, setting.to % DAY);
    let after = |target: u16| {
        let delta = target.saturating_add(DAY).saturating_sub(now.minute % DAY) % DAY;
        if delta == 0 {
            DAY
        } else {
            delta
        }
    };
    let minutes = match (setting.enabled, from == to) {
        (true, false) => after(from).min(after(to)),
        (true, true) => after(from),
        (false, _) => after(to),
    };
    now.epoch
        .saturating_sub(now.epoch.rem_euclid(60))
        .saturating_add(i64::from(minutes).saturating_mul(60))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(enabled: bool, from: u16, to: u16) -> Setting {
        Setting {
            enabled,
            temperature: 4000,
            from: from * 60,
            to: to * 60,
            until: 0,
        }
    }

    /// 14:00 on a day whose midnight is the epoch's, plus `seconds`.
    fn at_time(minute: u16, day: i64, seconds: i64) -> Now {
        Now {
            epoch: day * 86_400 + i64::from(minute) * 60 + seconds,
            minute,
        }
    }

    #[test]
    fn night_light_schedule_inside_and_outside() {
        let evening = at(true, 20, 23);
        assert_eq!(shown(&evening, 19 * 60 + 59), NEUTRAL);
        assert_eq!(shown(&evening, 20 * 60), 4000, "from is inside");
        assert_eq!(shown(&evening, 23 * 60), NEUTRAL, "to is outside");
        assert_eq!(shown(&at(false, 20, 23), 21 * 60), NEUTRAL, "off");
    }

    #[test]
    fn night_light_schedule_past_midnight_and_all_day() {
        let night = at(true, 21, 7);
        assert_eq!(shown(&night, 22 * 60), 4000);
        assert_eq!(shown(&night, 3 * 60), 4000);
        assert_eq!(shown(&night, 7 * 60), NEUTRAL);
        assert_eq!(shown(&night, 12 * 60), NEUTRAL);
        assert_eq!(shown(&at(true, 9, 9), 3 * 60), 4000, "equal ends: all day");
        assert_eq!(shown(&night, DAY + 3 * 60), 4000, "modulo a day");
    }

    #[test]
    fn night_light_temperature_is_clamped() {
        let mut setting = at(true, 0, 0);
        setting.temperature = 1000;
        assert_eq!(shown(&setting, 0), WARMEST);
        setting.temperature = 9000;
        assert_eq!(shown(&setting, 0), NEUTRAL);
    }

    const SCHEMA: &str = include_str!(
        "../../../forge/specs/athanor-system-config/SOURCES/usr/share/glib-2.0/schemas/org.athanor.desktop.night-light.gschema.xml"
    );

    /// The text of key `name` in the shipped schema: its type, range and default.
    fn key(name: &str) -> (String, String) {
        let block = SCHEMA
            .split(&format!(r#"<key name="{name}" type=""#))
            .nth(1)
            .and_then(|rest| rest.split("</key>").next())
            .expect("the key is in the schema");
        let kind = block.split('"').next().expect("a type").to_owned();
        let default = block
            .split("<default>")
            .nth(1)
            .and_then(|rest| rest.split("</default>").next())
            .expect("a default")
            .to_owned();
        (kind, default)
    }

    #[test]
    fn night_light_schema_has_the_defaults_of_the_setting() {
        let d = Setting::default();
        assert_eq!(key("enabled"), ("b".to_owned(), d.enabled.to_string()));
        assert_eq!(
            key("temperature"),
            ("u".to_owned(), d.temperature.to_string())
        );
        assert_eq!(key("from"), ("u".to_owned(), d.from.to_string()));
        assert_eq!(key("to"), ("u".to_owned(), d.to.to_string()));
        assert_eq!(key("until"), ("x".to_owned(), d.until.to_string()));
        assert!(SCHEMA.contains(r#"<range min="2500" max="6500"/>"#));
        assert_eq!(SCHEMA.matches(r#"<range min="0" max="1439"/>"#).count(), 2);
    }

    #[test]
    fn night_light_until_turns_the_schedule_over() {
        let mut setting = at(false, 20, 6);
        setting.temperature = 4000;
        let now = at_time(14 * 60, 10, 0);
        assert_eq!(shown_at(&setting, now), NEUTRAL);
        setting.until = now.epoch + 3600;
        assert_eq!(shown_at(&setting, now), 4000, "held on");
        assert_eq!(
            shown_at(&setting, at_time(15 * 60, 10, 0)),
            NEUTRAL,
            "until is outside"
        );
        let mut on = at(true, 20, 6);
        on.until = now.epoch + 3600;
        assert_eq!(
            shown_at(&on, at_time(22 * 60, 10, 0)),
            4000,
            "no hold past until"
        );
        assert_eq!(shown_at(&on, at_time(21 * 60, 10, 0)), 4000);
        let inside = at_time(21 * 60, 10, 0);
        on.until = inside.epoch + 600;
        assert_eq!(
            shown_at(&on, inside),
            NEUTRAL,
            "held off inside the schedule"
        );
    }

    #[test]
    fn night_light_press_before_the_schedule_lasts_until_its_end() {
        // The defaults: a press at 14:00 shows night light until 06:00, enabled or not.
        let now = at_time(14 * 60, 10, 25);
        let until = 11 * 86_400 + 6 * 3600;
        for enabled in [true, false] {
            let mut setting = at(enabled, 20, 6);
            let given = turn_over(&setting, now);
            let expected = if enabled {
                10 * 86_400 + 20 * 3600
            } else {
                until
            };
            assert_eq!(given, expected, "enabled {enabled}");
            setting.until = given;
            // A second press while held turns it back, which the schedule alone gives.
            assert_eq!(turn_over(&setting, now), 0);
        }
    }

    #[test]
    fn night_light_press_across_midnight() {
        // Inside a schedule that crosses midnight: off until its end the next morning.
        let setting = at(true, 21, 7);
        let now = at_time(23 * 60 + 30, 10, 0);
        assert_eq!(turn_over(&setting, now), 11 * 86_400 + 7 * 3600);
        // After midnight the end is the same day.
        let now = at_time(2 * 60, 11, 59);
        assert_eq!(turn_over(&setting, now), 11 * 86_400 + 7 * 3600);
        // Disabled, at 23:30: on until the next `to`, 07:00.
        let off = at(false, 21, 7);
        assert_eq!(
            turn_over(&off, at_time(23 * 60 + 30, 10, 0)),
            11 * 86_400 + 7 * 3600
        );
    }

    #[test]
    fn night_light_press_with_equal_ends() {
        // From equal to to: all day while enabled; off until the next occurrence of `from`.
        let setting = at(true, 9, 9);
        let now = at_time(12 * 60, 10, 0);
        assert_eq!(turn_over(&setting, now), 11 * 86_400 + 9 * 3600);
        // At the instant of `from` itself the next occurrence is a day on.
        let now = at_time(9 * 60, 10, 0);
        assert_eq!(turn_over(&setting, now), 11 * 86_400 + 9 * 3600);
        // Disabled: the schedule shows nothing; on until the next `to`.
        assert_eq!(
            turn_over(&at(false, 9, 9), at_time(12 * 60, 10, 0)),
            11 * 86_400 + 9 * 3600
        );
    }

    #[test]
    fn night_light_until_beyond_48_hours_is_none() {
        let mut setting = at(false, 20, 6);
        let now = at_time(14 * 60, 10, 0);
        setting.until = now.epoch + 48 * 3600;
        assert_eq!(shown_at(&setting, now), 4000, "48 hours exactly holds");
        setting.until = now.epoch + 48 * 3600 + 1;
        assert_eq!(shown_at(&setting, now), NEUTRAL, "past the bound is none");
        // So a press that finds one writes as if there were none.
        assert_eq!(turn_over(&setting, now), 11 * 86_400 + 6 * 3600);
    }

    #[test]
    fn night_light_a_clock_set_ends_or_revives_the_hold() {
        let mut setting = at(false, 20, 6);
        setting.until = 10 * 86_400 + 15 * 3600;
        assert_eq!(shown_at(&setting, at_time(14 * 60, 10, 0)), 4000);
        // The clock set forward past `until`: the schedule again.
        assert_eq!(shown_at(&setting, at_time(16 * 60, 10, 0)), NEUTRAL);
        // The clock set back before it: held again, and a press then writes the schedule's end.
        assert_eq!(shown_at(&setting, at_time(13 * 60, 10, 0)), 4000);
        // A clock set a week back: `until` is beyond the bound, so none.
        assert_eq!(shown_at(&setting, at_time(14 * 60, 3, 0)), NEUTRAL);
    }
}
