//! Date and Time (doc_settings.md SE19): automatic time (`SetNTP`) and the time zone
//! (`ListTimezones`, `SetTimezone`) through systemd-timedated, each asked of an administrator
//! through polkit's `auth_admin_keep`, with no rule of Settings' own (SE7); the clock's format
//! and the week numbers through the table, immediately.
//!
//! Maintainer decision, 2026-12-19: the manual time (`SetTime`, with Sal's calendar and time
//! entry) is absent, tracked by #2125; the time zone is a plain drop-down, with its search in
//! #2127.

use std::cell::RefCell;
use std::rc::Rc;

use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_settings_core::writes::handle;
use glib::variant::ToVariant;

use super::sysbus::{self, TIMEDATED, TIMEDATED_PATH};
use super::{Bind, Bound, Ctx, Notifier, Page, RowSpec};
use crate::gsettings::Store;
use crate::i18n::tr;
use crate::row;

const PAGE: &str = "datetime";
const INTERFACE: &str = "org.gnome.desktop.interface";
const CALENDAR: &str = "org.gnome.desktop.calendar";
/// The values of `clock-format`, in the order of the drop-down.
const FORMATS: [&str; 2] = ["24h", "12h"];
/// The height of the page's viewport, as the Accessibility page's.
// shortcut: a fixed viewport, until Settings' window takes its height from the compositor
// (SL3); a taller window still scrolls the page in 440 px.
const VIEW_HEIGHT: f32 = 440.0;

/// What a control of the page does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    Ntp,
    Timezone,
    ClockFormat,
    WeekNumbers,
}

impl Bind for Control {
    type Slot = Control;

    fn slot(self) -> Option<Control> {
        Some(self)
    }
}

/// What timedated told the page, and what it refused since.
#[derive(Default)]
struct State {
    ntp: Option<bool>,
    timezone: Option<String>,
    zones: Vec<String>,
    unread: Option<String>,
    refused: Option<(Control, String)>,
    saved: Option<Control>,
}

/// The page of SE19 for date and time.
pub struct DateTime {
    bus: Option<gio::DBusConnection>,
    store: Store,
    state: Rc<RefCell<State>>,
    started: bool,
    bound: Bound<Control>,
}

/// The page, on the system bus and the default GSettings.
pub fn new() -> Box<dyn Page> {
    Box::new(DateTime::new(None, Store::default()))
}

impl DateTime {
    /// The page, with `bus` in place of the system bus and `store` for GSettings; a test lends
    /// them.
    pub fn new(bus: Option<gio::DBusConnection>, store: Store) -> Self {
        Self {
            bus,
            store,
            state: Rc::default(),
            started: false,
            bound: Bound::default(),
        }
    }

    /// Reads `NTP`, `Timezone` and the list of zones; each answer draws the page again.
    fn read(&self, dirty: &Notifier) {
        let (state, notify) = (self.state.clone(), dirty.clone());
        sysbus::system(&self.bus, move |bus| {
            let bus = match bus {
                Ok(bus) => bus,
                Err(error) => {
                    state.borrow_mut().unread = Some(error);
                    return notify.notify();
                }
            };
            for name in ["NTP", "Timezone"] {
                let (state, notify) = (state.clone(), notify.clone());
                sysbus::property(&bus, TIMEDATED, TIMEDATED_PATH, TIMEDATED, name, move |value| {
                    let mut state = state.borrow_mut();
                    match value {
                        Ok(value) if name == "NTP" => state.ntp = value.get::<bool>(),
                        Ok(value) => state.timezone = value.str().map(str::to_owned),
                        Err(error) => state.unread = Some(error),
                    }
                    notify.notify();
                });
            }
            let (state, notify) = (state.clone(), notify.clone());
            sysbus::call(
                &bus,
                TIMEDATED,
                TIMEDATED_PATH,
                TIMEDATED,
                "ListTimezones",
                None,
                false,
                move |reply| {
                    let mut state = state.borrow_mut();
                    match reply {
                        Ok(reply) => {
                            state.zones = reply
                                .child_value(0)
                                .get::<Vec<String>>()
                                .unwrap_or_default();
                        }
                        Err(error) => state.unread = Some(error),
                    }
                    notify.notify();
                },
            );
        });
    }

    /// Sends `method` to timedated as an administrator and records the answer; `done` runs on
    /// success.
    fn ask(
        &self,
        ctx: &Ctx,
        control: Control,
        method: &'static str,
        parameters: glib::Variant,
        done: impl FnOnce(&mut State) + 'static,
    ) {
        let (state, dirty) = (self.state.clone(), ctx.dirty.clone());
        sysbus::system(&self.bus, move |bus| {
            let answer = move |reply: Result<(), String>| {
                let mut state = state.borrow_mut();
                match reply {
                    Ok(()) => {
                        state.saved = Some(control);
                        done(&mut state);
                    }
                    Err(error) => {
                        tracing::error!(%error, method, "timedated refused");
                        state.refused = Some((control, error));
                    }
                }
                dirty.notify();
            };
            match bus {
                Ok(bus) => sysbus::call(
                    &bus,
                    TIMEDATED,
                    TIMEDATED_PATH,
                    TIMEDATED,
                    method,
                    Some(parameters),
                    true,
                    move |reply| answer(reply.map(|_| ())),
                ),
                Err(error) => answer(Err(error)),
            }
        });
    }

    fn group(ctx: &Ctx, ui: &mut Ui, parent: WidgetId, name: &str) -> WidgetId {
        let group = ui.add(parent, Kind::Group(name.to_owned()));
        row::heading(ui, group, ctx.look, name);
        group
    }

    /// Writes a key of the table and records the answer on the control's row.
    fn write_key(&mut self, ctx: &Ctx, control: Control, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.bound.saved_at(control);
            }
            Err(error) => {
                tracing::error!(%error, ?control, "cannot write a date setting");
                self.bound.refuse(control, error);
            }
        }
        ctx.dirty.notify();
    }
}

impl Page for DateTime {
    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        if !self.started {
            self.started = true;
            self.read(ctx.dirty);
        }
        let (ntp, timezone, zones, unread) = {
            let mut state = self.state.borrow_mut();
            if let Some((control, error)) = state.refused.take() {
                self.bound.refuse(control, error);
            }
            if let Some(control) = state.saved.take() {
                self.bound.saved_at(control);
            }
            (
                state.ntp,
                state.timezone.clone(),
                state.zones.clone(),
                state.unread.clone(),
            )
        };
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Date and Time"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let view = ui.scroll(column, VIEW_HEIGHT);
        let body = row::column(ui, view);
        if let Some(error) = unread {
            let text = tr("The time settings cannot be read: {}").replacen("{}", &error, 1);
            let label = ui.add(body, Kind::Label(text));
            ctx.look.note(ui, label);
        }

        let group = Self::group(ctx, ui, body, &tr("Date and Time"));
        if let Some(on) = ntp {
            let spec = RowSpec {
                control: Control::Ntp,
                title: &tr("Set the time automatically"),
                note: tr("Asks for an administrator's password"),
            };
            self.bound.switch(ui, group, spec, on);
        }
        if let Some(current) = timezone.filter(|_| !zones.is_empty()) {
            let items: Vec<&str> = zones.iter().map(String::as_str).collect();
            let selected = zones.iter().position(|zone| *zone == current).unwrap_or_default();
            let spec = RowSpec {
                control: Control::Timezone,
                title: &tr("Time zone"),
                note: tr("Asks for an administrator's password"),
            };
            self.bound
                .drop_down(ui, group, ctx.look, spec, &items, selected);
        }

        let group = Self::group(ctx, ui, body, &tr("Clock"));
        let format = handle::<String>(PAGE, INTERFACE, "clock-format")
            .and_then(|format| self.store.read(&format).ok());
        if let Some(format) = format {
            let twenty_four = tr("24-hour");
            let twelve = tr("12-hour");
            let spec = RowSpec {
                control: Control::ClockFormat,
                title: &tr("Clock format"),
                note: String::new(),
            };
            let selected = FORMATS.iter().position(|each| *each == format).unwrap_or_default();
            self.bound.drop_down(
                ui,
                group,
                ctx.look,
                spec,
                &[twenty_four.as_str(), twelve.as_str()],
                selected,
            );
        }
        let weeks = handle::<bool>(PAGE, CALENDAR, "show-weekdate")
            .and_then(|weeks| self.store.read(&weeks).ok());
        if let Some(on) = weeks {
            let spec = RowSpec {
                control: Control::WeekNumbers,
                title: &tr("Week numbers"),
                note: tr("Show the number of the week in the calendar"),
            };
            self.bound.switch(ui, group, spec, on);
        }
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        let (Event::Toggled(id) | Event::Changed(id)) = *event else {
            return;
        };
        let Some(control) = self.bound.find(id) else {
            return;
        };
        match control {
            Control::Ntp => {
                let on = ui.is_active(id);
                self.ask(ctx, control, "SetNTP", (on, true).to_variant(), move |state| {
                    state.ntp = Some(on);
                });
            }
            Control::Timezone => {
                let zones = self.state.borrow().zones.clone();
                if let Some(zone) = ui.chosen(id).and_then(|at| zones.get(at)).cloned() {
                    let kept = zone.clone();
                    self.ask(ctx, control, "SetTimezone", (zone, true).to_variant(), move |state| {
                        state.timezone = Some(kept);
                    });
                }
            }
            Control::ClockFormat => {
                let format = ui.chosen(id).and_then(|at| FORMATS.get(at)).copied();
                let result = format
                    .zip(handle::<String>(PAGE, INTERFACE, "clock-format"))
                    .ok_or_else(|| "clock-format is not in the table".to_owned())
                    .and_then(|(format, key)| {
                        self.store
                            .write(&key, format.to_owned())
                            .map_err(|error| error.to_string())
                    });
                self.write_key(ctx, control, result);
            }
            Control::WeekNumbers => {
                let result = handle::<bool>(PAGE, CALENDAR, "show-weekdate")
                    .ok_or_else(|| "show-weekdate is not in the table".to_owned())
                    .and_then(|key| {
                        self.store
                            .write(&key, ui.is_active(id))
                            .map_err(|error| error.to_string())
                    });
                self.write_key(ctx, control, result);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gsettings::testing;
    use crate::pages::sysbus::fake::{pump, start, Fake};
    use crate::pages::test_harness::Harness;

    const INTERFACE_SCHEMA: &str = r#"<schemalist><schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
<key name="clock-format" type="s"><default>'24h'</default><summary>s</summary></key></schema>
<schema id="org.gnome.desktop.calendar" path="/org/gnome/desktop/calendar/">
<key name="show-weekdate" type="b"><default>false</default><summary>s</summary></key></schema></schemalist>"#;

    fn ready(name: &str) -> (DateTime, Fake, Harness, testing::Private) {
        let private = testing::private(name, &[("datetime.gschema.xml", INTERFACE_SCHEMA)], "/");
        let fake = start(name);
        let mut page = DateTime::new(Some(fake.client.clone()), private.store());
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let state = page.state.clone();
        pump(|| {
            let state = state.borrow();
            state.ntp.is_some() && state.timezone.is_some() && !state.zones.is_empty()
        });
        harness.draw(&mut page);
        (page, fake, harness, private)
    }

    fn calls(fake: &Fake, method: &str) -> Vec<(String, bool)> {
        fake.calls
            .borrow()
            .iter()
            .filter(|(each, _, _)| each == method)
            .map(|(_, text, asks)| (text.clone(), *asks))
            .collect()
    }

    #[test]
    fn automatic_time_and_the_time_zone_ask_timedated_interactively() {
        let (mut page, fake, mut harness, _private) = ready("datetime-calls");
        harness.toggle(&mut page, "Set the time automatically", false);
        pump(|| !calls(&fake, "SetNTP").is_empty());
        assert_eq!(calls(&fake, "SetNTP"), [("(false, true)".to_owned(), true)]);
        assert!(!fake.ntp.get());
        harness.choose(&mut page, "Time zone", 1);
        pump(|| !calls(&fake, "SetTimezone").is_empty());
        assert_eq!(
            calls(&fake, "SetTimezone"),
            [("('Europe/Berlin', true)".to_owned(), true)]
        );
        assert_eq!(*fake.timezone.borrow(), "Europe/Berlin");
        assert!(
            calls(&fake, "SetTime").is_empty(),
            "the manual time is absent (#2125)"
        );
    }

    #[test]
    fn a_refusal_is_noted_on_its_row() {
        let (mut page, fake, mut harness, _private) = ready("datetime-refused");
        fake.deny.set(true);
        harness.toggle(&mut page, "Set the time automatically", false);
        let state = page.state.clone();
        pump(|| state.borrow().refused.is_some());
        harness.draw(&mut page);
        assert!(page.bound.error(Control::Ntp).is_some());
        assert!(fake.ntp.get());
    }

    #[test]
    fn the_clock_format_and_week_numbers_write_their_keys_alone() {
        let (mut page, _fake, mut harness, _private) = ready("datetime-keys");
        harness.choose(&mut page, "Clock format", 1);
        harness.toggle(&mut page, "Week numbers", true);
        let format = handle::<String>(PAGE, INTERFACE, "clock-format").expect("key");
        let weeks = handle::<bool>(PAGE, CALENDAR, "show-weekdate").expect("key");
        assert_eq!(page.store.read(&format).as_deref(), Ok("12h"));
        assert_eq!(page.store.read(&weeks), Ok(true));
    }
}
