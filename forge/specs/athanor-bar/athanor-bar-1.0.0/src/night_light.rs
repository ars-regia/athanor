//! Night light's relay (doc_session_daemons.md SD3, doc_own_stack.md decision 37): the bar, which
//! holds `athanor_a11y_manager_v1`'s grant, reads `org.athanor.desktop.night-light`, works out
//! the temperature to show and sends it to the own compositor, now and whenever it changes.
//!
//! The bar's one-second tick reads the wall clock and the zone again each time, so the end of
//! the schedule, a resume from suspend, a set clock and a new time zone all reach the relay as a
//! tick that finds another value, with no timer of its own. Only a changed value is sent.

use std::cell::Cell;
use std::rc::{Rc, Weak};

use athanor_sulphur_client::night_light::{self, Now, Setting};
use athanor_sulphur_client::Client;
use gio::prelude::*;

use crate::clock::Clock;

/// The GSettings schema of night light (SD3).
pub const SCHEMA: &str = "org.athanor.desktop.night-light";

/// Sends the temperature for `setting` at `now` through `send`, unless it is the one `last`
/// holds; `Ok(true)` when it sent. A setting outside the schema's range is clamped by
/// `night_light::shown_at` and logged here, since the compositor ends a connection that sends
/// one outside 2500 to 6500 K.
///
/// # Errors
///
/// What `send` returns.
pub fn deliver<E>(
    setting: &Setting,
    now: Now,
    last: &mut Option<u32>,
    send: impl FnOnce(u32) -> Result<(), E>,
) -> Result<bool, E> {
    if !(night_light::WARMEST..=night_light::NEUTRAL).contains(&setting.temperature) {
        tracing::warn!(
            kelvin = setting.temperature,
            "night light's temperature is outside 2500 to 6500 K; it is clamped"
        );
    }
    let kelvin = night_light::shown_at(setting, now);
    if *last == Some(kelvin) {
        return Ok(false);
    }
    // Remembered only once the compositor took it, so a refused value is tried again.
    send(kelvin)?;
    *last = Some(kelvin);
    Ok(true)
}

/// The setting the keys hold now.
fn read(settings: &gio::Settings) -> Setting {
    let minutes = |key| u16::try_from(settings.uint(key)).unwrap_or(0);
    Setting {
        enabled: settings.boolean("enabled"),
        temperature: settings.uint("temperature"),
        from: minutes("from"),
        to: minutes("to"),
        until: settings.int64("until"),
    }
}

/// What the keys and the time are at `time`, in the zone the clock shows.
fn now(time: &glib::DateTime) -> Now {
    Now {
        epoch: time.to_unix(),
        minute: u16::try_from(time.hour().saturating_mul(60).saturating_add(time.minute()))
            .unwrap_or(0),
    }
}

/// The relay's state, shared by the tick and by the keys' change handler.
struct Shared {
    client: Weak<Client>,
    clock: Clock,
    last: Cell<Option<u32>>,
    /// The clock could not be read at the last run: logged once, not every second.
    failed: Cell<bool>,
    /// The last send was refused: logged once, not every second.
    refused: Cell<bool>,
}

impl Shared {
    fn run(&self, settings: &gio::Settings) {
        let time = match self.clock.now() {
            Ok(time) => {
                self.failed.set(false);
                time
            }
            Err(err) => {
                if !self.failed.replace(true) {
                    tracing::warn!(error = %err, "night light cannot read the time");
                }
                return;
            }
        };
        let Some(client) = self.client.upgrade() else {
            return;
        };
        let mut last = self.last.get();
        let sent = deliver(&read(settings), now(&time), &mut last, |kelvin| {
            client.set_night_light(kelvin)
        });
        self.last.set(last);
        match sent {
            Ok(true) => self.refused.set(false),
            Ok(false) => {}
            // Tried again at the next tick, logged once until a send works.
            Err(err) => {
                if !self.refused.replace(true) {
                    tracing::info!(error = %err, "night light cannot reach the compositor");
                }
            }
        }
    }
}

/// The relay: keeps the keys watched and sends at each tick that finds another temperature.
pub struct Relay {
    settings: gio::Settings,
    shared: Rc<Shared>,
}

impl Relay {
    /// Follows the keys, and sends the temperature now. `None`, logged, without the schema.
    pub fn start(client: &Rc<Client>) -> Option<Relay> {
        let schema = gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true);
        if schema.is_none() {
            tracing::warn!("{SCHEMA} is not installed; night light is not applied");
            return None;
        }
        let settings = gio::Settings::new(SCHEMA);
        let shared = Rc::new(Shared {
            client: Rc::downgrade(client),
            clock: Clock::new(),
            last: Cell::new(None),
            failed: Cell::new(false),
            refused: Cell::new(false),
        });
        let changed = shared.clone();
        settings.connect_changed(None, move |settings, _| changed.run(settings));
        shared.run(&settings);
        Some(Relay { settings, shared })
    }

    /// Reads the time again; sends when the temperature differs from the last one sent.
    pub fn tick(&self) {
        self.shared.run(&self.settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setting(enabled: bool) -> Setting {
        Setting {
            enabled,
            ..Setting::default()
        }
    }

    /// What `deliver` sends, or `None` when it sends nothing.
    fn step(setting: &Setting, now: Now, last: &mut Option<u32>) -> Option<u32> {
        let mut sent = None;
        deliver(setting, now, last, |kelvin| {
            sent = Some(kelvin);
            Ok::<(), ()>(())
        })
        .ok()?;
        sent
    }

    #[test]
    fn night_light_relay_sends_again_after_a_refused_send() {
        let on = setting(true);
        let mut last = None;
        let refused = deliver(&on, at(21, 0), &mut last, |_| Err("no manager"));
        assert_eq!(refused, Err("no manager"));
        assert_eq!(last, None, "a refused value is not remembered");
        assert_eq!(step(&on, at(21, 1), &mut last), Some(4000), "tried again");
        assert_eq!(step(&on, at(21, 2), &mut last), None, "then silent");
    }

    fn at(hour: u16, minute: u16) -> Now {
        Now {
            epoch: 1_000_000 + i64::from(hour * 60 + minute) * 60,
            minute: hour * 60 + minute,
        }
    }

    #[test]
    fn night_light_relay_sends_the_first_value_and_then_only_a_change() {
        let on = setting(true);
        let mut last = None;
        assert_eq!(
            step(&on, at(12, 0), &mut last),
            Some(6500),
            "the start sends"
        );
        assert_eq!(
            step(&on, at(12, 1), &mut last),
            None,
            "a tick with no change is silent"
        );
        assert_eq!(step(&on, at(19, 59), &mut last), None);
        assert_eq!(
            step(&on, at(20, 0), &mut last),
            Some(4000),
            "the schedule's start"
        );
        assert_eq!(step(&on, at(23, 0), &mut last), None);
        assert_eq!(
            step(&on, at(6, 0), &mut last),
            Some(6500),
            "the schedule's end"
        );
    }

    #[test]
    fn night_light_relay_follows_the_keys_the_clock_and_until() {
        let mut last = None;
        let mut s = setting(true);
        assert_eq!(step(&s, at(22, 0), &mut last), Some(4000));
        s.temperature = 3000;
        assert_eq!(step(&s, at(22, 0), &mut last), Some(3000), "a key changed");
        s.enabled = false;
        assert_eq!(step(&s, at(22, 0), &mut last), Some(6500));
        // The clock set, or a new zone: another minute of the day, another value.
        s.enabled = true;
        assert_eq!(
            step(&s, at(12, 0), &mut last),
            None,
            "off outside the schedule, as before"
        );
        assert_eq!(
            step(&s, at(21, 0), &mut last),
            Some(3000),
            "the clock set into it"
        );
        assert_eq!(step(&s, at(12, 0), &mut last), Some(6500), "and out of it");
        // The tile's turn: held on until `until`, then the schedule again.
        s.until = at(12, 0).epoch + 600;
        assert_eq!(step(&s, at(12, 0), &mut last), Some(3000));
        assert_eq!(step(&s, at(12, 9), &mut last), None);
        assert_eq!(
            step(&s, at(12, 10), &mut last),
            Some(6500),
            "until ends the turn"
        );
    }

    #[test]
    fn night_light_relay_clamps_a_temperature_outside_the_range() {
        let mut s = setting(true);
        s.from = 0;
        s.to = 0;
        let mut last = None;
        s.temperature = 100;
        assert_eq!(step(&s, at(1, 0), &mut last), Some(night_light::WARMEST));
        s.temperature = 90_000;
        assert_eq!(step(&s, at(1, 0), &mut last), Some(night_light::NEUTRAL));
    }
}
