//! Night light's manual schedule (doc_own_stack.md decision 37, `doc_settings.md` SE24): the
//! colour temperature to send athanor-sulphur through `Client::set_night_light` for the setting
//! and the time of day. The compositor knows neither: it draws what the bar sends.

/// Night light off: the image unchanged.
pub const NEUTRAL: u32 = 6500;
/// The warmest temperature athanor-sulphur draws.
pub const WARMEST: u32 = 2500;
/// The minutes of a day.
const DAY: u16 = 24 * 60;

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

#[cfg(test)]
mod tests {
    use super::*;

    fn at(enabled: bool, from: u16, to: u16) -> Setting {
        Setting {
            enabled,
            temperature: 4000,
            from: from * 60,
            to: to * 60,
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
}
