//! Power, battery and idle (doc_settings.md SE11): the `athanor-controls` Battery page (the
//! charge, its health and limit, the power profile, the brightness), then blank and suspend,
//! `org.athanor.desktop.idle`'s three timers, written through SE7's table. The factory values
//! are the schema's defaults: Settings writes a timer only when the person chooses one.

use athanor_controls::sal::{battery, Turn};
use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_settings_core::writes::handle;

use super::{Bind, Bound, Ctx, Page, RowSpec};
use crate::gsettings::Store;
use crate::i18n::tr;
use crate::row;

const PAGE: &str = "power";
const IDLE: &str = "org.athanor.desktop.idle";
/// The height of the page's viewport, as the Accessibility page's.
// shortcut: a fixed viewport, until Settings' window takes its height from the compositor
// (SL3); a taller window still scrolls the page in 440 px.
const VIEW_HEIGHT: f32 = 440.0;

/// The blank timer's choices, in seconds; 0 is never (SE11).
pub const BLANK: &[u32] = &[60, 120, 180, 300, 600, 900, 1800, 0];
/// The suspend timers' choices, in seconds; 0 is never (SE11).
pub const SUSPEND: &[u32] = &[900, 1200, 1800, 2700, 3600, 5400, 0];

/// A timer of the page: its key, and the choices it offers.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Timer {
    key: &'static str,
    choices: &'static [u32],
}

const BLANK_AFTER: Timer = Timer {
    key: "blank-after",
    choices: BLANK,
};
const ON_BATTERY: Timer = Timer {
    key: "suspend-after-battery",
    choices: SUSPEND,
};
const PLUGGED_IN: Timer = Timer {
    key: "suspend-after-ac",
    choices: SUSPEND,
};

impl Bind for Timer {
    /// A refusal is shown on the row of the timer whose write it refused.
    type Slot = &'static str;

    fn slot(self) -> Option<&'static str> {
        Some(self.key)
    }
}

/// The Power page, on GSettings' default backend.
pub fn new() -> Box<dyn Page> {
    on(Store::default())
}

/// The Power page on `store`.
pub fn on(store: Store) -> Box<dyn Page> {
    Box::new(Power {
        store,
        battery: None,
        on_battery: false,
        bound: Bound::default(),
    })
}

/// The page of SE11.
pub struct Power {
    store: Store,
    /// The shared Battery page, made at the first draw with the models.
    battery: Option<battery::Page>,
    /// The machine had a battery at the last draw: the battery's timer is shown only then.
    on_battery: bool,
    bound: Bound<Timer>,
}

impl Power {
    /// The drop-down of `timer`, at the choice nearest its stored value, when its key is
    /// installed.
    fn timer(
        &mut self,
        ctx: &Ctx,
        ui: &mut Ui,
        parent: WidgetId,
        timer: Timer,
        row: (String, String),
    ) {
        let Some(handle) = handle::<u32>(PAGE, IDLE, timer.key) else {
            return;
        };
        let stored = match self.store.read(&handle) {
            Ok(stored) => stored,
            Err(error) => {
                tracing::warn!(%error, "a power row is not shown");
                return;
            }
        };
        let items: Vec<String> = timer
            .choices
            .iter()
            .map(|&seconds| label(seconds))
            .collect();
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        let (title, note) = row;
        let row = RowSpec {
            control: timer,
            title: &title,
            note,
        };
        let at = nearest(timer.choices, stored);
        self.bound.drop_down(ui, parent, ctx.look, row, &items, at);
    }

    /// Whether the models give the machine a battery.
    fn has_battery(ctx: &Ctx) -> bool {
        ctx.services
            .is_some_and(|services| services.battery.0.borrow().battery.is_some())
    }
}

impl Page for Power {
    fn refusal(&mut self) -> Option<String> {
        self.bound.refusal()
    }

    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Power"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let view = ui.scroll(column, VIEW_HEIGHT);
        let body = row::column(ui, view);
        if let Some(services) = ctx.services {
            let look = ctx.controls_look(|_| None, 16.0);
            let page = self
                .battery
                .get_or_insert_with(|| battery::Page::new(services));
            page.build(ui, body, &look);
            page.opened(ui);
        }
        self.on_battery = Self::has_battery(ctx);

        let name = tr("Blank and suspend");
        let group = ui.add(body, Kind::Group(name.clone()));
        row::heading(ui, group, ctx.look, &name);
        let blank = (
            tr("Blank screen after"),
            tr("The screen locks when it blanks"),
        );
        self.timer(ctx, ui, group, BLANK_AFTER, blank);
        if self.on_battery {
            let row = (tr("Suspend after, on battery"), String::new());
            self.timer(ctx, ui, group, ON_BATTERY, row);
        }
        let row = (tr("Suspend after, plugged in"), String::new());
        self.timer(ctx, ui, group, PLUGGED_IN, row);
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        if let Some(page) = &mut self.battery {
            if page.event(ui, event) {
                return;
            }
        }
        let Event::Changed(id) = *event else {
            return;
        };
        let Some(timer) = self.bound.find(id) else {
            return;
        };
        let Some(&seconds) = ui.chosen(id).and_then(|at| timer.choices.get(at)) else {
            return;
        };
        let written = match handle::<u32>(PAGE, IDLE, timer.key) {
            Some(handle) => self
                .store
                .write(&handle, seconds)
                .map_err(|error| error.to_string()),
            None => Err(format!(
                "{IDLE} {} is not the Power page's to write",
                timer.key
            )),
        };
        match written {
            Ok(()) => {
                if self.bound.saved_at(timer) {
                    ctx.dirty.notify();
                }
            }
            Err(error) => {
                tracing::error!(%error, key = timer.key, "cannot write an idle timer");
                self.bound.refuse(timer, error);
                // Drawn again from the store, so the control shows what holds, with the error.
                ctx.dirty.notify();
            }
        }
    }

    fn turn(&mut self, ctx: &Ctx, ui: &mut Ui) -> Turn {
        let Some(page) = &mut self.battery else {
            return Turn::Unchanged;
        };
        let turn = page.turn(ui);
        if Self::has_battery(ctx) != self.on_battery {
            return Turn::Rebuild;
        }
        turn
    }

    fn section(&self, id: &str) -> Option<WidgetId> {
        (id == "idle")
            .then(|| self.bound.widget(BLANK_AFTER))
            .flatten()
    }

    fn leave(&mut self) {
        self.bound.saved();
        if let Some(page) = &mut self.battery {
            page.discarded();
        }
    }
}

/// The words of a choice of `seconds`.
fn label(seconds: u32) -> String {
    match seconds / 60 {
        0 => tr("Never"),
        1 => tr("1 minute"),
        minutes => tr("{} minutes").replacen("{}", &minutes.to_string(), 1),
    }
}

/// The index of the choice of `choices` that shows `stored`: never for 0, else the nearest
/// timer, so a value written elsewhere (420 s) shows as the nearest choice and is written only
/// when the person chooses one.
fn nearest(choices: &[u32], stored: u32) -> usize {
    let timers = choices.iter().enumerate().filter(|(_, &each)| each != 0);
    let found = if stored == 0 {
        choices.iter().position(|&each| each == 0)
    } else {
        timers
            .min_by_key(|(_, &each)| each.abs_diff(stored))
            .map(|(at, _)| at)
    };
    found.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gsettings::testing::{self, idle_schema, TempDir};
    use crate::pages::test_harness::{on_context, settle, Harness, Models};
    use athanor_services::battery::{Battery, BatteryCommand, BatteryState, Charge, Profiles};
    use std::path::{Path, PathBuf};

    /// The page on a private store with Athanor's idle schema, whose keyfile writes beneath
    /// `root` alone.
    fn page(name: &str, root: &str) -> (Power, PathBuf, TempDir) {
        let schemas = [("org.athanor.desktop.idle.gschema.xml", idle_schema())];
        let (store, keyfile, dir) = testing::store(&format!("power-{name}"), &schemas, root);
        let page = Power {
            store,
            battery: None,
            on_battery: false,
            bound: Bound::default(),
        };
        (page, keyfile, dir)
    }

    /// The keys the keyfile holds, as `key=seconds`, whether or not GVariant's text names the
    /// type.
    fn written(keyfile: &Path) -> Vec<String> {
        std::fs::read_to_string(keyfile)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains('='))
            .map(|line| line.replacen("uint32 ", "", 1))
            .collect()
    }

    fn on_battery() -> BatteryState {
        BatteryState {
            battery: Some(Battery {
                percent: 72.0,
                charge: Charge::Discharging,
                seconds: None,
            }),
            ..BatteryState::default()
        }
    }

    /// The labels of the page, in order.
    fn labels(ui: &Ui) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![Ui::ROOT];
        while let Some(at) = stack.pop() {
            if let Kind::Label(text) = &ui.widget(at).kind {
                out.push(text.clone());
            }
            stack.extend(ui.widget(at).children.iter().rev());
        }
        out
    }

    #[test]
    fn a_choice_writes_its_timer_in_seconds_and_drawing_writes_nothing() {
        let (mut page, keyfile, _dir) = page("choice", "/");
        let mut harness = Harness::new();
        assert!(page.present(&harness.ctx()), "always listed");
        harness.draw(&mut page);
        page.leave();
        harness.draw(&mut page);
        assert!(
            written(&keyfile).is_empty(),
            "the factory values stay the schema's"
        );
        assert!(
            labels(&harness.ui).contains(&"The screen locks when it blanks".to_owned()),
            "LP5's note"
        );
        assert!(
            page.bound.widget(ON_BATTERY).is_none(),
            "no battery, no battery timer"
        );
        let blank = page.bound.widget(BLANK_AFTER).expect("the blank timer");
        assert_eq!(harness.ui.chosen(blank), Some(3), "5 minutes, D6's default");
        let items: Vec<String> = BLANK.iter().map(|&seconds| label(seconds)).collect();
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        harness.ui.set_drop_down(blank, &items, 4);
        harness.event(&mut page, &Event::Changed(blank));
        let plugged = page.bound.widget(PLUGGED_IN).expect("the plugged-in timer");
        let items: Vec<String> = SUSPEND.iter().map(|&seconds| label(seconds)).collect();
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        harness.ui.set_drop_down(plugged, &items, 4);
        harness.event(&mut page, &Event::Changed(plugged));
        assert_eq!(
            written(&keyfile),
            ["blank-after=600", "suspend-after-ac=3600"]
        );
        assert!(!harness.dirty.take(), "the writes succeeded");
    }

    #[test]
    fn a_stored_timer_off_the_menu_shows_the_nearest_and_stays() {
        let (mut page, keyfile, _dir) = page("nearest", "/");
        let blank = handle::<u32>(PAGE, IDLE, "blank-after").expect("in the table");
        page.store.write(&blank, 420).expect("written elsewhere");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let id = page.bound.widget(BLANK_AFTER).expect("the blank timer");
        assert_eq!(harness.ui.chosen(id), Some(3), "5 minutes is nearest 7");
        assert_eq!(written(&keyfile), ["blank-after=420"]);
    }

    #[test]
    fn a_refused_write_is_noted_on_its_row() {
        let (mut page, _, _dir) = page("refused", "/org/elsewhere/");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let blank = page.bound.widget(BLANK_AFTER).expect("the blank timer");
        harness.ui.set_drop_down(blank, &["a"; 8], 0);
        harness.event(&mut page, &Event::Changed(blank));
        assert!(harness.dirty.take(), "drawn again with the store's value");
        harness.draw(&mut page);
        assert!(labels(&harness.ui)
            .iter()
            .any(|text| text.starts_with("Not saved: ") && text.ends_with("is not writable")));
    }

    #[test]
    fn a_power_mode_is_asked_of_the_model_without_a_battery() {
        /// The "Performance" radio button of the page as drawn.
        fn performance(harness: &Harness) -> WidgetId {
            let mut all = vec![Ui::ROOT];
            let mut at = 0;
            while let Some(&id) = all.get(at) {
                all.extend(harness.ui.widget(id).children.iter().copied());
                at += 1;
            }
            all.into_iter()
                .find(|&id| {
                    matches!(&harness.ui.widget(id).kind,
                        Kind::Toggle { label, radio: true, .. } if label == "Performance")
                })
                .expect("the profiles' radio buttons")
        }
        on_context(|context| {
            let (mut page, keyfile, _dir) = page("profile", "/");
            let mut models = Models::new();
            let mut harness = Harness::new();
            harness.services = Some(models.services.clone());

            // A desktop with no power-profiles-daemon: no mode to choose.
            settle(context);
            harness.draw(&mut page);
            assert!(!harness.ui.is_visible(performance(&harness)));

            // A desktop with one: the modes, though there is no battery.
            models.battery.send_replace(BatteryState {
                profiles: Some(Profiles {
                    offered: vec!["power-saver", "balanced", "performance"],
                    active: "balanced".to_owned(),
                }),
                ..BatteryState::default()
            });
            settle(context);
            harness.draw(&mut page);
            let performance = performance(&harness);
            assert!(harness.ui.is_visible(performance));
            let event = harness.ui.activate(performance).expect("chosen");
            harness.event(&mut page, &event);
            settle(context);
            assert_eq!(
                models.battery_commands.try_recv(),
                Ok(BatteryCommand::SetProfile("performance".to_owned()))
            );
            assert!(written(&keyfile).is_empty(), "a mode is not a timer");
        });
    }

    #[test]
    fn the_battery_timer_follows_the_battery() {
        on_context(|context| {
            let (mut page, _, _dir) = page("battery", "/");
            let models = Models::new();
            models.battery.send_replace(on_battery());
            let mut harness = Harness::new();
            harness.services = Some(models.services.clone());
            settle(context);
            harness.draw(&mut page);
            assert!(page.bound.widget(ON_BATTERY).is_some(), "on a battery");
            assert_eq!(harness.turn(&mut page), Turn::Unchanged);
            models.battery.send_replace(BatteryState::default());
            settle(context);
            assert_eq!(harness.turn(&mut page), Turn::Rebuild);
            assert!(page.bound.widget(ON_BATTERY).is_none(), "the battery went");
        });
    }

    #[test]
    fn a_stored_timer_shows_the_nearest_choice_and_zero_shows_never() {
        assert_eq!(nearest(BLANK, 300), 3);
        assert_eq!(nearest(BLANK, 420), 3, "7 min is nearer 5 than 10");
        assert_eq!(
            nearest(BLANK, 7200),
            6,
            "beyond the menu, its longest timer"
        );
        assert_eq!(nearest(BLANK, 1), 0);
        assert_eq!(BLANK[nearest(BLANK, 0)], 0);
        assert_eq!(SUSPEND[nearest(SUSPEND, 0)], 0);
        assert_eq!(nearest(SUSPEND, 900), 0);
    }

    #[test]
    fn every_choice_lies_in_the_tables_range() {
        for (key, choices) in [
            ("blank-after", BLANK),
            ("suspend-after-battery", SUSPEND),
            ("suspend-after-ac", SUSPEND),
        ] {
            let handle = handle::<u32>(PAGE, IDLE, key).expect("in the table");
            for &seconds in choices {
                assert_eq!(handle.check(seconds), Ok(seconds), "{key}");
            }
        }
        assert_eq!(label(0), "Never");
        assert_eq!(label(60), "1 minute");
        assert_eq!(label(5400), "90 minutes");
    }

    /// M20f: the "idle" section starts at the blank timer.
    #[test]
    fn the_idle_section_starts_at_the_blank_timer() {
        let (mut page, _, _dir) = page("section", "/");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        assert!(page.section("idle").is_some());
        assert_eq!(page.section("idle"), page.bound.widget(BLANK_AFTER));
    }
}
