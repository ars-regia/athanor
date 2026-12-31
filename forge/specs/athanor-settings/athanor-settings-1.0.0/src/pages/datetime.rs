//! Date and Time (doc_settings.md SE19): automatic time (`SetNTP`), the date and the time by
//! hand while it is off (`SetTime`) and the time zone (`ListTimezones`, `SetTimezone`) through
//! systemd-timedated, each asked of an administrator through polkit's `auth_admin_keep`, with no
//! rule of Settings' own (SE7); the clock's format and the week numbers through the table,
//! immediately.
//!
//! The date and the time are sent together by their own button, so that a person choosing them
//! is asked for a password once and the clock never takes a value half chosen. Maintainer
//! decision, 2026-12-19: the time zone is a plain drop-down, with its search in #2127.

use std::cell::RefCell;
use std::rc::Rc;

use athanor_sal::{
    CalendarText, Date, Event, IconTheme, Image, Kind, Time, TimeText, Ui, WidgetId,
};
use athanor_settings_core::writes::handle;
use glib::variant::ToVariant;

use super::sysbus::{self, TIMEDATED, TIMEDATED_PATH};
use super::{Bind, Bound, Ctx, Notifier, Page, Reply, RowSpec};
use crate::gsettings::Store;
use crate::i18n::{self, tr};
use crate::row;

const PAGE: &str = "datetime";
const INTERFACE: &str = "org.gnome.desktop.interface";
const CALENDAR: &str = "org.gnome.desktop.calendar";
/// The values of `clock-format`, in the order of the drop-down.
const FORMATS: [&str; 2] = ["24h", "12h"];
/// The icon theme of Athanor's surfaces, which has the calendar's arrows.
const ICON_THEME: &str = "Adwaita";
/// What a control of the page does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    Ntp,
    Date,
    Time,
    SetTime,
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

/// What timedated told the page.
#[derive(Default)]
struct State {
    ntp: Option<bool>,
    timezone: Option<String>,
    zones: Vec<String>,
    unread: Option<String>,
    /// The answers to writes, in order, for the page to show on their rows at the next draw.
    answers: Vec<Reply<Control>>,
    /// The date and the time chosen and not sent yet, each once a person changed it, kept while
    /// the page is drawn again.
    chosen: (Option<Date>, Option<Time>),
    /// Whether a `SetTime` has no answer yet: another would move the date twice, as a difference.
    setting: bool,
}

/// The date and the time of `now`.
fn wall(now: &glib::DateTime) -> Option<(Date, Time)> {
    let date = Date {
        year: now.year(),
        month: u8::try_from(now.month()).ok()?,
        day: u8::try_from(now.day_of_month()).ok()?,
    };
    let time = Time {
        hour: u8::try_from(now.hour()).ok()?,
        minute: u8::try_from(now.minute()).ok()?,
    };
    Some((date, time))
}

/// The microseconds and the `relative` of `SetTime` that put the date and the time of `chosen` in
/// place of the clock's own at `now`. With no time chosen they are a difference, so that the clock
/// keeps running while the administrator's password is asked. `None` for a time the zone skips; of
/// one it repeats, the one in the offset of `now`.
fn to_send(now: &glib::DateTime, chosen: (Option<Date>, Option<Time>)) -> Option<(i64, bool)> {
    let (today, clock) = wall(now)?;
    let asked = (chosen.0.unwrap_or(today), chosen.1.unwrap_or(clock));
    let (date, time) = asked;
    let (month, day) = (i32::from(date.month), i32::from(date.day));
    let (hour, minute) = (i32::from(time.hour), i32::from(time.minute));
    let seconds = if chosen.1.is_none() {
        now.seconds()
    } else {
        0.0
    };
    let zone = now.timezone();
    let at = glib::DateTime::new(&zone, date.year, month, day, hour, minute, seconds).ok()?;
    // GLib moves a time the zone skips.
    if wall(&at) != Some(asked) {
        return None;
    }
    let shift = glib::TimeSpan(at.utc_offset().0.saturating_sub(now.utc_offset().0));
    let twin = at.add(shift).ok().filter(|twin| wall(twin) == Some(asked));
    let at = twin.unwrap_or(at);
    if chosen.1.is_none() {
        return Some((at.difference(now).0, true));
    }
    Some((at.to_unix().checked_mul(1_000_000)?, false))
}

/// The names the calendar shows, in the language of the time locale; `None` when GLib cannot
/// format one.
fn calendar_text() -> Option<CalendarText> {
    // 7 January 2001 was a Sunday.
    let format = |month: i32, day: i32, pattern: &str| {
        let date = glib::DateTime::from_utc(2001, month, day, 0, 0, 0.0).ok()?;
        date.format(pattern).ok().map(String::from)
    };
    let months: Vec<String> = (1..=12)
        .map(|month| format(month, 1, "%OB"))
        .collect::<Option<_>>()?;
    let weekdays: Vec<String> = (7..14)
        .map(|day| format(1, day, "%a"))
        .collect::<Option<_>>()?;
    Some(CalendarText {
        months: months.try_into().ok()?,
        weekdays: weekdays.try_into().ok()?,
        arrows: [
            tr("Previous month"),
            tr("Next month"),
            tr("Previous year"),
            tr("Next year"),
        ],
    })
}

/// The calendar's start and end arrows in the text's colour, each pointing to its edge.
fn arrows(ctx: &Ctx) -> Result<[Image; 2], String> {
    let icons = IconTheme::system(ICON_THEME);
    let arrow = |name| {
        icons
            .image(name, 16, 2)
            .map(|image| image.tinted(ctx.look.theme.text))
            .map_err(|error| error.to_string())
    };
    let (start, end) = (arrow("pan-start-symbolic")?, arrow("pan-end-symbolic")?);
    Ok(if i18n::is_rtl() {
        [end, start]
    } else {
        [start, end]
    })
}

/// The page of SE19 for date and time.
pub struct DateTime {
    bus: Option<gio::DBusConnection>,
    store: Store,
    state: Rc<RefCell<State>>,
    started: bool,
    bound: Bound<Control>,
    /// The failure to read as drawn last: a new one is spoken.
    failed: Option<String>,
    /// The one to speak.
    unsaid: Option<String>,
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
            failed: None,
            unsaid: None,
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
                sysbus::property(
                    &bus,
                    TIMEDATED,
                    TIMEDATED_PATH,
                    TIMEDATED,
                    name,
                    move |value| {
                        let mut state = state.borrow_mut();
                        match value {
                            Ok(value) if name == "NTP" => state.ntp = value.get::<bool>(),
                            Ok(value) => state.timezone = value.str().map(str::to_owned),
                            Err(error) => state.unread = Some(error),
                        }
                        notify.notify();
                    },
                );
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
        Self::send(&self.bus, state, dirty, control, (method, parameters), done);
    }

    /// `ask` on `bus`, without the page.
    fn send(
        bus: &Option<gio::DBusConnection>,
        state: Rc<RefCell<State>>,
        dirty: Notifier,
        control: Control,
        (method, parameters): (&'static str, glib::Variant),
        done: impl FnOnce(&mut State) + 'static,
    ) {
        sysbus::system(bus, move |bus| {
            let answer = move |reply: Result<(), String>| {
                let mut state = state.borrow_mut();
                if control == Control::SetTime {
                    state.setting = false;
                }
                match &reply {
                    Ok(()) => done(&mut state),
                    Err(error) => tracing::error!(%error, method, "timedated refused"),
                }
                state.answers.push((control, reply));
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

    /// The rows of the date and the time by hand, active while automatic time is off.
    fn manual(&mut self, ctx: &Ctx, ui: &mut Ui, group: WidgetId, zone: &str, active: bool) {
        let now = glib::TimeZone::from_identifier(Some(zone))
            .and_then(|zone| glib::DateTime::now(&zone).ok())
            .and_then(|now| wall(&now));
        let (Some((today, clock)), Some(text)) = (now, calendar_text()) else {
            tracing::error!(zone, "the time cannot be read in the time zone");
            return;
        };
        let arrows = match arrows(ctx) {
            Ok(arrows) => arrows,
            Err(error) => {
                tracing::error!(%error, "the calendar has no arrows");
                return;
            }
        };
        let twelve = handle::<String>(PAGE, INTERFACE, "clock-format")
            .and_then(|format| self.store.read(&format).ok())
            .is_some_and(|format| format == "12h");
        let chosen = self.state.borrow().chosen;
        let (date, time) = (chosen.0.unwrap_or(today), chosen.1.unwrap_or(clock));

        let rows = row::column(ui, group);
        let first = athanor_i18n::first_weekday();
        let calendar = ui.calendar(rows, &text, &arrows, first, today);
        ui.set_date(calendar, date);
        self.bound.push(calendar, Control::Date);
        let row = row::row_frame(ui, rows, ctx.look, &tr("Time"), None);
        let text = TimeText {
            label: tr("Time"),
            hours: tr("Hours"),
            minutes: tr("Minutes"),
            am: tr("AM"),
            pm: tr("PM"),
        };
        let entry = ui.time_entry(row, &text, twelve, time);
        self.bound.push(entry, Control::Time);
        let note = if active {
            tr("Asks for an administrator's password")
        } else {
            tr("Turn off the automatic time to set them by hand")
        };
        let note = self.bound.note(Control::SetTime, note);
        let title = tr("Set the date and the time");
        let button = row::button(ui, rows, ctx.look, &title, Some(&note), &tr("Set"));
        self.bound.push(button, Control::SetTime);
        for id in [calendar, entry, button] {
            ui.set_sensitive(id, active);
        }
    }

    /// Sends the date and the time chosen, unless automatic time is on: timedated refuses them
    /// then, after it has asked for the password. The time zone is read again first: another
    /// program can have changed it since the page read it. A press before the answer to the last
    /// one does nothing.
    fn set_time(&self, ctx: &Ctx) {
        // Read now: the page can be left, or the choice changed, before the zone is known.
        let chosen = {
            let mut state = self.state.borrow_mut();
            if state.ntp != Some(false) || state.setting {
                return;
            }
            state.setting = true;
            state.chosen
        };
        let (state, dirty) = (self.state.clone(), ctx.dirty.clone());
        sysbus::system(&self.bus, move |bus| {
            let refuse = |state: &RefCell<State>, dirty: &Notifier, error: String| {
                tracing::error!(%error, "the time was not set");
                let mut state = state.borrow_mut();
                state.setting = false;
                state.answers.push((Control::SetTime, Err(error)));
                dirty.notify();
            };
            let bus = match bus {
                Ok(bus) => bus,
                Err(error) => return refuse(&state, &dirty, error),
            };
            let lent = Some(bus.clone());
            let read = move |zone: Result<glib::Variant, String>| {
                let zone = match zone {
                    Ok(zone) => zone.str().map(str::to_owned),
                    Err(error) => return refuse(&state, &dirty, error),
                };
                let sent = zone
                    .as_deref()
                    .and_then(|zone| glib::TimeZone::from_identifier(Some(zone)))
                    .and_then(|zone| glib::DateTime::now(&zone).ok())
                    .and_then(|now| to_send(&now, chosen));
                state.borrow_mut().timezone = zone;
                let Some((micros, relative)) = sent else {
                    return refuse(&state, &dirty, tr("This date and time do not exist"));
                };
                let call = ("SetTime", (micros, relative, true).to_variant());
                Self::send(&lent, state, dirty, Control::SetTime, call, move |state| {
                    if state.chosen == chosen {
                        state.chosen = (None, None);
                    }
                });
            };
            sysbus::property(&bus, TIMEDATED, TIMEDATED_PATH, TIMEDATED, "Timezone", read);
        });
    }

    /// Records the answer to the write of a key of the table, after those of timedated so far.
    fn write_key(&self, ctx: &Ctx, control: Control, result: Result<(), String>) {
        if let Err(error) = &result {
            tracing::error!(%error, ?control, "cannot write a date setting");
        }
        self.state.borrow_mut().answers.push((control, result));
        ctx.dirty.notify();
    }
}

impl Page for DateTime {
    fn refusal(&mut self) -> Option<String> {
        self.unsaid.take().or_else(|| self.bound.refusal())
    }

    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        if !self.started {
            self.started = true;
            self.read(ctx.dirty);
        }
        let (ntp, timezone, zones, unread) = {
            let mut state = self.state.borrow_mut();
            self.bound.answered(std::mem::take(&mut state.answers));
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
        let view = ui.scroll(column, ctx.look.view_height());
        let body = row::column(ui, view);
        let failed = unread
            .map(|error| tr("The time settings cannot be read: {}").replacen("{}", &error, 1));
        if failed != self.failed {
            self.unsaid.clone_from(&failed);
            self.failed.clone_from(&failed);
        }
        if let Some(text) = failed {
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
        if let Some((on, zone)) = ntp.zip(timezone.as_deref()) {
            self.manual(ctx, ui, group, zone, !on);
        }
        if let Some(current) = timezone.filter(|_| !zones.is_empty()) {
            let items: Vec<&str> = zones.iter().map(String::as_str).collect();
            let selected = zones
                .iter()
                .position(|zone| *zone == current)
                .unwrap_or_default();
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
            let selected = FORMATS
                .iter()
                .position(|each| *each == format)
                .unwrap_or_default();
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
        let (Event::Toggled(id) | Event::Changed(id) | Event::Clicked(id)) = *event else {
            return;
        };
        let Some(control) = self.bound.find(id) else {
            return;
        };
        match control {
            Control::Ntp => {
                let on = ui.is_active(id);
                self.ask(
                    ctx,
                    control,
                    "SetNTP",
                    (on, true).to_variant(),
                    move |state| {
                        state.ntp = Some(on);
                        state.chosen = (None, None);
                    },
                );
            }
            Control::Date => self.state.borrow_mut().chosen.0 = ui.date(id),
            Control::Time => self.state.borrow_mut().chosen.1 = ui.time(id),
            Control::SetTime => self.set_time(ctx),
            Control::Timezone => {
                let zones = self.state.borrow().zones.clone();
                if let Some(zone) = ui.chosen(id).and_then(|at| zones.get(at)).cloned() {
                    let kept = zone.clone();
                    self.ask(
                        ctx,
                        control,
                        "SetTimezone",
                        (zone, true).to_variant(),
                        move |state| {
                            state.timezone = Some(kept);
                        },
                    );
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

    /// Forgets what was chosen and not sent; the next visit reads timedated again.
    fn leave(&mut self) {
        self.bound.left();
        let mut state = self.state.borrow_mut();
        state.chosen = (None, None);
        state.unread = None;
        self.failed = None;
        self.started = false;
    }

    fn keeps_refusal(&self) -> bool {
        true
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gsettings::testing;
    use crate::pages::sysbus::fake::{pump, start, Fake};
    use crate::pages::test_harness::Harness;

    pub(crate) const INTERFACE_SCHEMA: &str = r#"<schemalist><schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
<key name="clock-format" type="s"><default>'24h'</default><summary>s</summary></key></schema>
<schema id="org.gnome.desktop.calendar" path="/org/gnome/desktop/calendar/">
<key name="show-weekdate" type="b"><default>false</default><summary>s</summary></key></schema></schemalist>"#;

    pub(crate) fn ready(name: &str) -> (DateTime, Fake, Harness, testing::Private) {
        let private = testing::private(name, &[("datetime.gschema.xml", INTERFACE_SCHEMA)], "/");
        let fake = start(name);
        let (page, harness) = ready_on(&fake, &private);
        (page, fake, harness, private)
    }

    /// The same on a fake the caller holds: one thread can hold only one.
    pub(crate) fn ready_on(fake: &Fake, private: &testing::Private) -> (DateTime, Harness) {
        let mut page = DateTime::new(Some(fake.client.clone()), private.store());
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let state = page.state.clone();
        pump(|| {
            let state = state.borrow();
            state.ntp.is_some() && state.timezone.is_some() && !state.zones.is_empty()
        });
        harness.draw(&mut page);
        (page, harness)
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
        assert!(calls(&fake, "SetTime").is_empty(), "no one set the time");
    }

    impl DateTime {
        /// The date and the time the page shows, when its rows are drawn.
        fn shown(&self, ui: &Ui) -> Option<(Date, Time)> {
            let date = ui.date(self.bound.widget(Control::Date)?)?;
            let time = ui.time(self.bound.widget(Control::Time)?)?;
            Some((date, time))
        }
    }

    /// Chooses `date` and `time` on the page's rows, as a person does, and returns the button.
    fn choose_time(page: &mut DateTime, harness: &mut Harness, date: Date, time: Time) -> WidgetId {
        let widget = |page: &DateTime, control| page.bound.widget(control).expect("the row");
        let calendar = widget(page, Control::Date);
        assert!(harness.ui.set_date(calendar, date));
        harness.event(page, &Event::Changed(calendar));
        // Another setting's answer draws the page again: what is chosen stays.
        harness.draw(page);
        let entry = widget(page, Control::Time);
        assert!(harness.ui.set_time(entry, time));
        harness.event(page, &Event::Changed(entry));
        harness.draw(page);
        widget(page, Control::SetTime)
    }

    const DATE: Date = Date {
        year: 2027,
        month: 7,
        day: 15,
    };
    const TIME: Time = Time {
        hour: 7,
        minute: 30,
    };

    fn turn_ntp_off(page: &mut DateTime, fake: &Fake, harness: &mut Harness) {
        harness.toggle(page, "Set the time automatically", false);
        let state = page.state.clone();
        pump(|| state.borrow().ntp == Some(false));
        assert!(!fake.ntp.get());
        harness.draw(page);
    }

    #[test]
    fn the_date_and_the_time_chosen_are_sent_in_the_time_zone_once() {
        let (mut page, fake, mut harness, _private) = ready("datetime-set");
        turn_ntp_off(&mut page, &fake, &mut harness);
        let button = choose_time(&mut page, &mut harness, DATE, TIME);
        assert!(harness.ui.is_sensitive(button));
        assert!(calls(&fake, "SetTime").is_empty(), "choosing sends nothing");
        harness.event(&mut page, &Event::Clicked(button));
        let state = page.state.clone();
        pump(|| state.borrow().chosen == (None, None));
        // 07:30 of a summer day in Europe/Rome is 05:30 UTC.
        assert_eq!(
            calls(&fake, "SetTime"),
            [("(1815629400000000, false, true)".to_owned(), true)]
        );
        harness.draw(&mut page);
        assert!(page.bound.error(Control::SetTime).is_none());
    }

    #[test]
    fn the_time_is_sent_in_the_zone_timedated_has_now() {
        let (mut page, fake, mut harness, _private) = ready("datetime-zone-changed");
        turn_ntp_off(&mut page, &fake, &mut harness);
        let button = choose_time(&mut page, &mut harness, DATE, TIME);
        *fake.timezone.borrow_mut() = "UTC".to_owned();
        harness.event(&mut page, &Event::Clicked(button));
        pump(|| !calls(&fake, "SetTime").is_empty());
        assert_eq!(
            calls(&fake, "SetTime"),
            [("(1815636600000000, false, true)".to_owned(), true)]
        );
    }

    #[test]
    fn a_page_left_at_once_still_sends_what_was_chosen() {
        let (mut page, fake, mut harness, _private) = ready("datetime-left-at-once");
        turn_ntp_off(&mut page, &fake, &mut harness);
        let button = choose_time(&mut page, &mut harness, DATE, TIME);
        *fake.timezone.borrow_mut() = "UTC".to_owned();
        harness.event(&mut page, &Event::Clicked(button));
        page.leave();
        pump(|| !calls(&fake, "SetTime").is_empty());
        assert_eq!(
            calls(&fake, "SetTime"),
            [("(1815636600000000, false, true)".to_owned(), true)]
        );
    }

    #[test]
    fn a_second_press_before_the_answer_sends_nothing() {
        let (mut page, fake, mut harness, _private) = ready("datetime-pressed-twice");
        turn_ntp_off(&mut page, &fake, &mut harness);
        let state = page.state.clone();
        // Refused, then accepted: each answer lets the next press through.
        for (deny, sent) in [(true, 1), (false, 2)] {
            fake.deny.set(deny);
            let button = choose_time(&mut page, &mut harness, DATE, TIME);
            harness.event(&mut page, &Event::Clicked(button));
            harness.event(&mut page, &Event::Clicked(button));
            pump(|| !state.borrow().setting);
            assert_eq!(calls(&fake, "SetTime").len(), sent);
        }
    }

    /// The instant `utc` (day, hour, minute, second of October 2027) in Europe/Rome.
    fn rome(day: i32, hour: i32, minute: i32, second: f64) -> glib::DateTime {
        let zone = glib::TimeZone::from_identifier(Some("Europe/Rome")).expect("the zone");
        glib::DateTime::from_utc(2027, 10, day, hour, minute, second)
            .and_then(|at| at.to_timezone(&zone))
            .expect("an instant")
    }

    #[test]
    fn what_was_not_chosen_is_the_clock_s_own_when_it_is_sent() {
        let now = rome(20, 8, 20, 42.0);
        assert_eq!(to_send(&now, (None, None)), Some((0, true)));
        let date = Date {
            year: 2027,
            month: 10,
            day: 22,
        };
        let two_days = 2 * 86_400_000_000;
        assert_eq!(to_send(&now, (Some(date), None)), Some((two_days, true)));
        let time = Time { hour: 7, minute: 5 };
        let at = rome(20, 5, 5, 0.0).to_unix() * 1_000_000;
        assert_eq!(to_send(&now, (None, Some(time))), Some((at, false)));
    }

    #[test]
    fn a_skipped_time_is_refused_and_a_repeated_one_keeps_the_offset_of_now() {
        let at = |hour, minute| Some(Time { hour, minute });
        // Europe/Rome skips 02:00 to 03:00 on 28 March 2027.
        let spring = Some(Date {
            year: 2027,
            month: 3,
            day: 28,
        });
        assert_eq!(to_send(&rome(20, 8, 0, 0.0), (spring, at(2, 30))), None);
        assert!(to_send(&rome(20, 8, 0, 0.0), (spring, at(3, 0))).is_some());
        // It has 02:30 twice on 31 October 2027: at 00:30 and at 01:30 UTC.
        let (first, second) = (rome(31, 0, 30, 0.0), rome(31, 1, 30, 0.0));
        let of = |at: &glib::DateTime| Some((at.to_unix() * 1_000_000, false));
        assert_eq!(to_send(&first, (None, at(2, 30))), of(&first));
        assert_eq!(to_send(&second, (None, at(2, 30))), of(&second));
    }

    #[test]
    fn a_refused_time_is_noted_on_its_row_and_what_was_chosen_stays() {
        let (mut page, fake, mut harness, _private) = ready("datetime-set-refused");
        turn_ntp_off(&mut page, &fake, &mut harness);
        let button = choose_time(&mut page, &mut harness, DATE, TIME);
        fake.deny.set(true);
        harness.event(&mut page, &Event::Clicked(button));
        let state = page.state.clone();
        pump(|| !state.borrow().answers.is_empty());
        harness.draw(&mut page);
        assert!(page.bound.error(Control::SetTime).is_some());
        assert!(harness
            .labels()
            .iter()
            .any(|text| text.starts_with("Not saved: ")));
        assert_eq!(page.shown(&harness.ui), Some((DATE, TIME)));
    }

    #[test]
    fn while_the_time_is_automatic_its_rows_take_no_input_and_nothing_is_sent() {
        let (mut page, fake, mut harness, _private) = ready("datetime-automatic");
        let button = choose_time(&mut page, &mut harness, DATE, TIME);
        for control in [Control::Date, Control::Time, Control::SetTime] {
            let id = page.bound.widget(control).expect("the row");
            assert!(!harness.ui.is_sensitive(id), "{control:?}");
        }
        harness.event(&mut page, &Event::Clicked(button));
        // The call after it has been answered, so one before it would have been.
        harness.choose(&mut page, "Time zone", 1);
        pump(|| !calls(&fake, "SetTimezone").is_empty());
        assert!(calls(&fake, "SetTime").is_empty());
    }

    #[test]
    fn leaving_the_page_forgets_the_time_not_sent() {
        let (mut page, fake, mut harness, _private) = ready("datetime-leave");
        turn_ntp_off(&mut page, &fake, &mut harness);
        choose_time(&mut page, &mut harness, DATE, TIME);
        page.leave();
        harness.draw(&mut page);
        assert_ne!(page.shown(&harness.ui).map(|(date, _)| date), Some(DATE));
    }

    #[test]
    fn a_refusal_is_noted_on_its_row() {
        let (mut page, fake, mut harness, _private) = ready("datetime-refused");
        fake.deny.set(true);
        harness.toggle(&mut page, "Set the time automatically", false);
        let state = page.state.clone();
        pump(|| !state.borrow().answers.is_empty());
        harness.draw(&mut page);
        assert!(page.bound.error(Control::Ntp).is_some());
        assert!(fake.ntp.get());
    }

    #[test]
    fn leaving_keeps_a_refusal_not_yet_spoken() {
        let (mut page, fake, mut harness, _private) = ready("datetime-leave-unsaid");
        fake.deny.set(true);
        harness.toggle(&mut page, "Set the time automatically", false);
        let state = page.state.clone();
        pump(|| !state.borrow().answers.is_empty());
        page.leave();
        harness.draw(&mut page);
        assert!(page.bound.error(Control::Ntp).is_some());
        page.leave();
        harness.draw(&mut page);
        assert!(page.bound.error(Control::Ntp).is_none(), "said once");

        // One of a key the page writes itself, with no draw since.
        page.write_key(
            &harness.ctx(),
            Control::WeekNumbers,
            Err("locked".to_owned()),
        );
        page.leave();
        harness.draw(&mut page);
        assert!(page.bound.error(Control::WeekNumbers).is_some());
        assert!(page.keeps_refusal(), "the window leaves it to the page");
    }

    #[test]
    fn a_refusal_after_a_write_that_succeeded_is_shown() {
        let (mut page, fake, mut harness, _private) = ready("datetime-last");
        let state = page.state.clone();
        fake.deny.set(true);
        harness.toggle(&mut page, "Set the time automatically", false);
        // An earlier write of the row was answered, and not drawn yet.
        state.borrow_mut().answers.push((Control::Ntp, Ok(())));
        pump(|| state.borrow().answers.len() == 2);
        harness.draw(&mut page);
        assert!(page.bound.error(Control::Ntp).is_some());

        // A key the page writes itself takes its turn after timedated's answer, and a failed
        // read does not silence either.
        let answer = (Control::Ntp, Err("denied".to_owned()));
        state.borrow_mut().answers.push(answer);
        state.borrow_mut().unread = Some("gone".to_owned());
        page.write_key(
            &harness.ctx(),
            Control::WeekNumbers,
            Err("locked".to_owned()),
        );
        harness.draw(&mut page);
        assert_eq!(page.bound.error(Control::WeekNumbers), Some("locked"));
        assert_eq!(
            harness.ui.announcement().map(|(text, _)| text),
            Some("The time settings cannot be read: gone Not saved: denied Not saved: locked")
        );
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

    #[test]
    fn a_failed_read_is_spoken_once_and_again_when_it_fails_again() {
        let private = testing::private(
            "datetime-spoken",
            &[("datetime.gschema.xml", INTERFACE_SCHEMA)],
            "/",
        );
        let fake = start("datetime-spoken");
        fake.deny.set(true);
        let mut page = DateTime::new(Some(fake.client.clone()), private.store());
        let mut harness = Harness::new();
        // What a draw speaks, "-" for nothing.
        let spoken = |harness: &mut Harness, page: &mut DateTime| {
            harness.ui.announce("-", athanor_sal::Priority::Polite);
            harness.draw(page);
            harness
                .ui
                .announcement()
                .map(|(text, _)| text.to_owned())
                .unwrap_or_default()
        };
        let state = page.state.clone();
        for visit in ["first", "second"] {
            assert_eq!(
                spoken(&mut harness, &mut page),
                "-",
                "{visit}: nothing failed yet"
            );
            pump(|| state.borrow().unread.is_some());
            let said = spoken(&mut harness, &mut page);
            assert!(
                said.starts_with("The time settings cannot be read: "),
                "{visit}: {said}"
            );
            assert_eq!(spoken(&mut harness, &mut page), "-", "not at every redraw");
            page.leave();
        }
    }
}
