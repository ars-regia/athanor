//! [`Kind::TimeEntry`]: a time of day, hours and minutes, as GNOME Settings' time editor shows
//! one (doc_settings.md SL6). Two spin buttons, [`Kind::TimeField`]s, with a colon between them
//! and, for a 12-hour clock, a button that says AM or PM and switches between them. Each field
//! is a stop of the focus and reads as a spin button: Up and Down step it by one, Page Up and
//! Page Down by ten minutes or one hour, Home and End go to its first and its last value, and
//! digits typed replace it; the − and + at its end and the wheel step it too. A field wraps at
//! its ends without carrying into the other. Hours, minutes and AM/PM stay left to right in
//! either direction, as times are written. The application gives the words and whether the clock
//! has 12 hours, as it gives a calendar its first weekday.

use super::{Event, Key, KeyOutcome, Kind, Ui, WidgetId};

/// A time of day on a 24-hour clock, whatever the entry shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Time {
    /// The hour, from 0 to 23.
    pub hour: u8,
    /// The minute, from 0 to 59.
    pub minute: u8,
}

impl Time {
    /// `self` within a day: an hour above 23 is 23, a minute above 59 is 59.
    fn valid(self) -> Self {
        Self {
            hour: self.hour.min(23),
            minute: self.minute.min(59),
        }
    }
}

/// The words a time entry says, in the user's language.
pub struct TimeText {
    /// The entry's name for assistive technologies.
    pub label: String,
    /// The name of the hours field.
    pub hours: String,
    /// The name of the minutes field.
    pub minutes: String,
    /// The word for the hours before noon on a 12-hour clock.
    pub am: String,
    /// The word for the hours from noon on a 12-hour clock.
    pub pm: String,
}

/// A time entry's state and the widgets it is made of. See [`Kind::TimeEntry`].
pub struct TimeEntry {
    pub(crate) label: String,
    time: Time,
    twelve: bool,
    am: String,
    pm: String,
    hours: WidgetId,
    minutes: WidgetId,
    meridiem: WidgetId,
}

/// A field of a time entry, hours or minutes. See [`Kind::TimeField`].
pub struct TimeField {
    pub(crate) name: String,
    pub(crate) value: u8,
    pub(crate) min: u8,
    pub(crate) max: u8,
    /// What it shows: two digits, but the hours of a 12-hour clock.
    pub(crate) text: String,
    /// The first of two digits typed.
    typed: Option<u8>,
}

impl TimeField {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            value: 0,
            min: 0,
            max: 59,
            text: String::new(),
            typed: None,
        }
    }

    /// `value` moved by `by`, wrapping round the field's range.
    fn stepped(&self, by: i32) -> u8 {
        let (min, max) = (i32::from(self.min), i32::from(self.max));
        let span = max.saturating_sub(min).saturating_add(1).max(1);
        let at = i32::from(self.value)
            .saturating_sub(min)
            .saturating_add(by)
            .rem_euclid(span);
        // Within min..=max, which fits a u8.
        u8::try_from(min.saturating_add(at)).unwrap_or(self.min)
    }
}

/// The width a field's − and + take at its end, each a square of its height.
pub(crate) fn steps_width(height: f32) -> f32 {
    2.0 * height
}

impl Ui {
    /// Adds a time entry at `time`, showing 12 hours with AM and PM when `twelve_hour`, else 24,
    /// named and worded by `text`. See [`Kind::TimeEntry`].
    ///
    /// # Panics
    ///
    /// When `parent` names no widget of this `Ui`.
    pub fn time_entry(
        &mut self,
        parent: WidgetId,
        text: &TimeText,
        twelve_hour: bool,
        time: Time,
    ) -> WidgetId {
        let id = self.add(
            parent,
            Kind::TimeEntry(Box::new(TimeEntry {
                label: text.label.clone(),
                time: time.valid(),
                twelve: twelve_hour,
                am: text.am.clone(),
                pm: text.pm.clone(),
                hours: parent,
                minutes: parent,
                meridiem: parent,
            })),
        );
        let hours = self.add(id, Kind::TimeField(TimeField::new(&text.hours)));
        self.add(id, Kind::Label(":".into()));
        let minutes = self.add(id, Kind::TimeField(TimeField::new(&text.minutes)));
        let meridiem = self.add(id, Kind::Button(String::new()));
        if let Some(Kind::TimeEntry(entry)) = self.widgets.get_mut(id).map(|w| &mut w.kind) {
            (entry.hours, entry.minutes, entry.meridiem) = (hours, minutes, meridiem);
        }
        self.refresh_time(id);
        id
    }

    /// The time of entry `id`, or `None` if it is not one.
    pub fn time(&self, id: WidgetId) -> Option<Time> {
        self.time_state(id).map(|entry| entry.time)
    }

    /// Sets entry `id` to `time`, an hour above 23 or a minute above 59 brought within the day,
    /// and raises no event, as a time set by the application is not the person's; `false`, and
    /// nothing changes, for another kind. Call [`Ui::layout`] afterwards.
    pub fn set_time(&mut self, id: WidgetId, time: Time) -> bool {
        let Some(Kind::TimeEntry(entry)) = self.widgets.get_mut(id).map(|w| &mut w.kind) else {
            return false;
        };
        entry.time = time.valid();
        self.refresh_time(id);
        true
    }

    /// Shows entry `id` on a 12-hour clock with AM and PM when `twelve_hour`, else on 24 hours,
    /// as the user's clock format changes; its time stays, and no event is raised. `false`, and
    /// nothing changes, for another kind. Call [`Ui::layout`] afterwards.
    pub fn set_twelve_hour(&mut self, id: WidgetId, twelve_hour: bool) -> bool {
        let Some(Kind::TimeEntry(entry)) = self.widgets.get_mut(id).map(|w| &mut w.kind) else {
            return false;
        };
        entry.twelve = twelve_hour;
        self.refresh_time(id);
        true
    }

    fn time_state(&self, id: WidgetId) -> Option<&TimeEntry> {
        match self.widgets.get(id).map(|w| &w.kind) {
            Some(Kind::TimeEntry(entry)) => Some(entry),
            _ => None,
        }
    }

    /// The time entry `id` is a part of, a field or the AM/PM button.
    pub(crate) fn time_of(&self, id: WidgetId) -> Option<WidgetId> {
        let parent = self.widgets.get(id)?.parent?;
        let entry = self.time_state(parent)?;
        [entry.hours, entry.minutes, entry.meridiem]
            .contains(&id)
            .then_some(parent)
    }

    /// Shows entry `id`'s time: each field's range, value and text, and the AM/PM button's word,
    /// the button shown only on a 12-hour clock.
    fn refresh_time(&mut self, id: WidgetId) {
        let Some(entry) = self.time_state(id) else {
            return;
        };
        let (time, twelve) = (entry.time, entry.twelve);
        let (hours, minutes, meridiem) = (entry.hours, entry.minutes, entry.meridiem);
        let word = if time.hour >= 12 {
            &entry.pm
        } else {
            &entry.am
        }
        .clone();
        let shown = if twelve {
            time.hour
                .saturating_add(11)
                .rem_euclid(12)
                .saturating_add(1)
        } else {
            time.hour
        };
        let (low, high) = if twelve { (1, 12) } else { (0, 23) };
        for (field, value, low, high, pad) in [
            (hours, shown, low, high, !twelve),
            (minutes, time.minute, 0, 59, true),
        ] {
            if let Some(Kind::TimeField(f)) = self.widgets.get_mut(field).map(|w| &mut w.kind) {
                (f.value, f.min, f.max) = (value, low, high);
                f.text = if pad {
                    format!("{value:02}")
                } else {
                    value.to_string()
                };
            }
        }
        self.set_text(meridiem, &word);
        self.set_visible(meridiem, twelve);
    }

    /// Sets field `field` of entry `id` to `value`, already within its range, and the entry's
    /// time from it: [`Event::Changed`] for the entry when the time changed.
    fn set_time_field(&mut self, id: WidgetId, field: WidgetId, value: u8) -> Option<Event> {
        let Some(Kind::TimeEntry(entry)) = self.widgets.get_mut(id).map(|w| &mut w.kind) else {
            return None;
        };
        let before = entry.time;
        if field == entry.minutes {
            entry.time.minute = value;
        } else if entry.twelve {
            // 12 is the hour before 1, in the morning as in the afternoon.
            entry.time.hour =
                value
                    .rem_euclid(12)
                    .saturating_add(if before.hour >= 12 { 12 } else { 0 });
        } else {
            entry.time.hour = value;
        }
        let after = entry.time;
        self.refresh_time(id);
        (after != before).then_some(Event::Changed(id))
    }

    /// Switches entry `id` between AM and PM: [`Event::Changed`].
    fn switch_meridiem(&mut self, id: WidgetId) -> Option<Event> {
        let Some(Kind::TimeEntry(entry)) = self.widgets.get_mut(id).map(|w| &mut w.kind) else {
            return None;
        };
        entry.time.hour = entry.time.hour.saturating_add(12).rem_euclid(24);
        self.refresh_time(id);
        Some(Event::Changed(id))
    }

    /// Moves time field `id` by `by`, wrapping round its range, as a key, a step or an
    /// assistive technology's increment does; `None` for another kind.
    pub(crate) fn step_time(&mut self, id: WidgetId, by: i32) -> Option<Event> {
        let Some(Kind::TimeField(field)) = self.widgets.get_mut(id).map(|w| &mut w.kind) else {
            return None;
        };
        field.typed = None;
        let value = field.stepped(by);
        self.set_time_field(self.time_of(id)?, id, value)
    }

    /// Sets time field `id` to `value`, as an assistive technology's SetValue does; `None`, and
    /// nothing changes, outside its range or for another kind.
    pub(crate) fn set_time_value(&mut self, id: WidgetId, value: f64) -> Option<Event> {
        let Some(Kind::TimeField(field)) = self.widgets.get_mut(id).map(|w| &mut w.kind) else {
            return None;
        };
        field.typed = None;
        let (min, max) = (f64::from(field.min), f64::from(field.max));
        if !(min..=max).contains(&value) || value.fract() != 0.0 {
            return None;
        }
        // A whole number within min..=max, which fits a u8.
        let value = value as u8;
        self.set_time_field(self.time_of(id)?, id, value)
    }

    /// Forgets a first digit typed in time field `id`, as the focus leaving it does.
    pub(super) fn forget_typed_time(&mut self, id: WidgetId) {
        if let Some(Kind::TimeField(field)) = self.widgets.get_mut(id).map(|w| &mut w.kind) {
            field.typed = None;
        }
    }

    /// A digit typed in time field `id`: one that can start a two-digit value within the
    /// field's range waits for a second, which completes it; any other is the value alone. A
    /// value out of the range is refused, and the field keeps its own.
    fn type_time(&mut self, id: WidgetId, digit: u8) -> Option<Event> {
        let entry = self.time_of(id)?;
        let Some(Kind::TimeField(field)) = self.widgets.get_mut(id).map(|w| &mut w.kind) else {
            return None;
        };
        let (value, first) = match field.typed.take() {
            Some(first) => (first.saturating_mul(10).saturating_add(digit), false),
            None => (digit, digit.saturating_mul(10) <= field.max),
        };
        if first {
            field.typed = Some(digit);
        }
        if !(field.min..=field.max).contains(&value) {
            return None;
        }
        self.set_time_field(entry, id, value)
    }

    /// A key on the focused part of a time entry: `None` when the focus is on none or the key
    /// is one its part leaves to the window, as Tab and the horizontal arrows.
    pub(super) fn time_key(&mut self, key: &Key) -> Option<KeyOutcome> {
        let focused = self.focus?;
        let entry = self.time_of(focused)?;
        if Some(focused) == self.time_state(entry).map(|e| e.meridiem) {
            return matches!(key, Key::Up | Key::Down)
                .then(|| KeyOutcome::taken(self.switch_meridiem(entry)));
        }
        let Some(Kind::TimeField(field)) = self.widgets.get_mut(focused).map(|w| &mut w.kind)
        else {
            return None;
        };
        let (min, max) = (field.min, field.max);
        let page = if field.max == 59 { 10 } else { 1 };
        let digit = match key {
            Key::Text(text) => text
                .parse::<u8>()
                .ok()
                .filter(|d| text.len() == 1 && *d < 10),
            _ => None,
        };
        if digit.is_none() {
            field.typed = None;
        }
        let event = match key {
            Key::Up => self.step_time(focused, 1),
            Key::Down => self.step_time(focused, -1),
            Key::PageUp => self.step_time(focused, page),
            Key::PageDown => self.step_time(focused, page.saturating_neg()),
            Key::Home => self.set_time_field(entry, focused, min),
            Key::End => self.set_time_field(entry, focused, max),
            Key::Text(_) => match digit {
                Some(digit) => self.type_time(focused, digit),
                // Other text does nothing, as in a numeric spin button.
                None => None,
            },
            _ => return None,
        };
        Some(KeyOutcome::taken(event))
    }

    /// Activates the AM/PM button `id` of a time entry, which switches it; `None` for any other
    /// widget, which activates as it does elsewhere.
    pub(super) fn time_activate(&mut self, id: WidgetId) -> Option<Option<Event>> {
        let entry = self.time_of(id)?;
        let meridiem = self.time_state(entry)?.meridiem;
        (id == meridiem).then(|| self.switch_meridiem(entry))
    }

    /// A press at `x` on time field `id`: on its − or its + it steps the field; `None` for
    /// another widget or elsewhere on the field. A press forgets a digit typed before it.
    pub(super) fn time_press(&mut self, id: WidgetId, x: f32) -> Option<Option<Event>> {
        let r = self.widgets.get(id)?.rect;
        let Some(Kind::TimeField(field)) = self.widgets.get_mut(id).map(|w| &mut w.kind) else {
            return None;
        };
        field.typed = None;
        let side = steps_width(r.h) / 2.0;
        let end = r.x + r.w;
        if x >= end - side {
            Some(self.step_time(id, 1))
        } else if x >= end - 2.0 * side {
            Some(self.step_time(id, -1))
        } else {
            None
        }
    }

    /// The wheel over a time field at the point steps it, up a step for a turn away from the
    /// person, and focuses it; `None` when no field is there, or a scroll's viewport hides
    /// the point of it, as [`Ui::hit`] finds.
    pub(super) fn time_wheel(&mut self, x: f32, y: f32, dy: i32) -> Option<Option<Event>> {
        let id = self.ids().find(|&id| {
            self.widgets
                .get(id)
                .is_some_and(|w| matches!(w.kind, Kind::TimeField(_)))
                && self.points_at(id, x, y)
        })?;
        self.set_focus(Some(id));
        Some(match dy.signum() {
            0 => None,
            sign => self.step_time(id, sign.saturating_neg()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Time, TimeText};
    use crate::{Event, Key, Kind, PointerButton, Theme, Ui, WidgetId};

    fn text() -> TimeText {
        TimeText {
            label: "Start".into(),
            hours: "Hours".into(),
            minutes: "Minutes".into(),
            am: "AM".into(),
            pm: "PM".into(),
        }
    }

    fn entry(twelve: bool, hour: u8, minute: u8) -> (Ui, WidgetId) {
        let mut ui = Ui::new("Time", Theme::default(), false);
        let id = ui.time_entry(Ui::ROOT, &text(), twelve, Time { hour, minute });
        ui.layout();
        (ui, id)
    }

    /// The hours field, the minutes field and the AM/PM button of entry `id`.
    fn parts(ui: &Ui, id: WidgetId) -> [WidgetId; 3] {
        let Kind::TimeEntry(entry) = &ui.widget(id).kind else {
            panic!("a time entry");
        };
        [entry.hours, entry.minutes, entry.meridiem]
    }

    /// What entry `id` shows: hours, minutes, and the AM/PM button's word if it is shown.
    fn shown(ui: &Ui, id: WidgetId) -> (String, String, Option<String>) {
        let [h, m, ap] = parts(ui, id);
        let text = |w| match &ui.widget(w).kind {
            Kind::TimeField(f) => f.text.clone(),
            _ => panic!("a field"),
        };
        let word = match &ui.widget(ap).kind {
            Kind::Button(t) => t.clone(),
            _ => panic!("a button"),
        };
        (text(h), text(m), ui.shown(ap).then_some(word))
    }

    fn key(ui: &mut Ui, focus: WidgetId, key: Key) -> Option<Event> {
        ui.set_focus(Some(focus));
        ui.key(key)
    }

    #[test]
    fn a_time_entry_keeps_its_time_in_24_hour_form() {
        let (mut ui, id) = entry(true, 19, 45);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 19,
                minute: 45
            })
        );
        assert_eq!(shown(&ui, id), ("7".into(), "45".into(), Some("PM".into())));
        assert!(ui.set_twelve_hour(id, false));
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 19,
                minute: 45
            })
        );
        assert_eq!(shown(&ui, id), ("19".into(), "45".into(), None));
        assert_eq!(ui.time(Ui::ROOT), None);
    }

    #[test]
    fn twelve_hours_shows_1_to_12_and_am_or_pm() {
        for (hour, minute, h, m, word) in [
            (0, 30, "12", "30", "AM"),
            (12, 5, "12", "05", "PM"),
            (23, 59, "11", "59", "PM"),
            (1, 0, "1", "00", "AM"),
        ] {
            let (ui, id) = entry(true, hour, minute);
            assert_eq!(
                shown(&ui, id),
                (h.into(), m.into(), Some(word.into())),
                "{hour}:{minute}"
            );
        }
        let (ui, id) = entry(false, 7, 3);
        assert_eq!(shown(&ui, id), ("07".into(), "03".into(), None));
    }

    #[test]
    fn up_at_the_last_value_wraps_to_the_first_without_carry() {
        let (mut ui, id) = entry(false, 23, 59);
        let [h, m, _] = parts(&ui, id);
        assert_eq!(key(&mut ui, m, Key::Up), Some(Event::Changed(id)));
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 23,
                minute: 0
            }),
            "no carry into the hour"
        );
        key(&mut ui, h, Key::Up);
        assert_eq!(ui.time(id), Some(Time { hour: 0, minute: 0 }));
        key(&mut ui, h, Key::Down);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 23,
                minute: 0
            })
        );
        // 12 hours: 12 is the first hour, 11 the last, and AM or PM stays.
        let (mut ui, id) = entry(true, 11, 0);
        let [h, _, _] = parts(&ui, id);
        key(&mut ui, h, Key::Up);
        assert_eq!(
            ui.time(id),
            Some(Time { hour: 0, minute: 0 }),
            "11 AM up is 12 AM"
        );
        key(&mut ui, h, Key::Down);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 11,
                minute: 0
            })
        );
    }

    #[test]
    fn page_up_steps_minutes_by_ten() {
        let (mut ui, id) = entry(false, 8, 55);
        let [h, m, _] = parts(&ui, id);
        key(&mut ui, m, Key::PageUp);
        assert_eq!(
            ui.time(id),
            Some(Time { hour: 8, minute: 5 }),
            "wraps, no carry"
        );
        key(&mut ui, m, Key::PageDown);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 8,
                minute: 55
            })
        );
        key(&mut ui, h, Key::PageUp);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 9,
                minute: 55
            }),
            "an hour a page"
        );
        key(&mut ui, m, Key::Home);
        key(&mut ui, h, Key::End);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 23,
                minute: 0
            })
        );
        assert_eq!(key(&mut ui, h, Key::End), None, "already there");
    }

    #[test]
    fn typed_digits_replace_the_field_and_refuse_an_out_of_range_value() {
        let (mut ui, id) = entry(false, 8, 0);
        let [h, m, _] = parts(&ui, id);
        let digit = |d: &str| Key::Text(d.into());
        // 1 may start 10 to 19: it is the value until a second digit completes it.
        key(&mut ui, h, digit("1"));
        assert_eq!(ui.time(id), Some(Time { hour: 1, minute: 0 }));
        key(&mut ui, h, digit("7"));
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 17,
                minute: 0
            })
        );
        // 3 starts no hour of 24: it is taken alone, and the next digit starts again.
        key(&mut ui, h, digit("3"));
        assert_eq!(ui.time(id), Some(Time { hour: 3, minute: 0 }));
        key(&mut ui, h, digit("2"));
        assert_eq!(ui.time(id), Some(Time { hour: 2, minute: 0 }));
        // 2 then 5 makes 25: refused, the field keeps 2, and the next digit starts again.
        assert_eq!(key(&mut ui, h, digit("5")), None);
        assert_eq!(ui.time(id), Some(Time { hour: 2, minute: 0 }));
        key(&mut ui, h, digit("3"));
        assert_eq!(ui.time(id), Some(Time { hour: 3, minute: 0 }));
        // Minutes: 6 to 9 alone, 4 and 5 then a second digit.
        key(&mut ui, m, digit("7"));
        assert_eq!(ui.time(id), Some(Time { hour: 3, minute: 7 }));
        key(&mut ui, m, digit("4"));
        key(&mut ui, m, digit("2"));
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 3,
                minute: 42
            })
        );
        // Another key forgets the first digit.
        key(&mut ui, m, digit("1"));
        key(&mut ui, m, Key::Up);
        key(&mut ui, m, digit("5"));
        assert_eq!(ui.time(id), Some(Time { hour: 3, minute: 5 }));
        // Text that is no digit does nothing.
        assert_eq!(key(&mut ui, m, digit("a")), None);
        // 12 hours: 0 then 7 is 7; 0 alone is no hour.
        let (mut ui, id) = entry(true, 15, 0);
        let [h, _, _] = parts(&ui, id);
        assert_eq!(key(&mut ui, h, digit("0")), None);
        key(&mut ui, h, digit("7"));
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 19,
                minute: 0
            }),
            "PM stays"
        );
    }

    #[test]
    fn a_first_digit_is_forgotten_when_the_focus_leaves_or_a_value_is_set() {
        let (mut ui, id) = entry(false, 8, 0);
        let [h, m, _] = parts(&ui, id);
        let digit = |d: &str| Key::Text(d.into());
        // 4 waits for a second digit; Tab away and back, and 2 starts again.
        key(&mut ui, m, digit("4"));
        ui.set_focus(Some(h));
        key(&mut ui, m, digit("2"));
        assert_eq!(ui.time(id), Some(Time { hour: 8, minute: 2 }));
        // An assistive technology's SetValue forgets it too.
        key(&mut ui, m, digit("4"));
        assert_eq!(ui.set_time_value(m, 30.0), Some(Event::Changed(id)));
        key(&mut ui, m, digit("7"));
        assert_eq!(ui.time(id), Some(Time { hour: 8, minute: 7 }));
    }

    #[test]
    fn the_wheel_leaves_a_field_scrolled_out_of_view() {
        let mut ui = Ui::new("Time", Theme::default(), false);
        let scroll = ui.scroll(Ui::ROOT, 4.0);
        let id = ui.time_entry(scroll, &text(), false, Time { hour: 8, minute: 0 });
        ui.add(Ui::ROOT, Kind::Button("After".into()));
        ui.layout();
        let [_, m, _] = parts(&ui, id);
        let (view, r) = (ui.widget(scroll).rect, ui.widget(m).rect);
        let y = view.bottom() + 1.0;
        assert!(
            r.contains(r.x + 2.0, y),
            "the field runs on under the viewport"
        );
        ui.pointer_wheel(r.x + 2.0, y, 0, -120);
        assert_eq!(ui.time(id), Some(Time { hour: 8, minute: 0 }));
        assert_ne!(ui.focus, Some(m));
    }

    #[test]
    fn switching_am_and_pm_moves_the_hour_by_twelve() {
        let (mut ui, id) = entry(true, 9, 15);
        let [_, _, ap] = parts(&ui, id);
        assert_eq!(ui.activate(ap), Some(Event::Changed(id)));
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 21,
                minute: 15
            })
        );
        assert_eq!(shown(&ui, id).2, Some("PM".into()));
        assert_eq!(key(&mut ui, ap, Key::Up), Some(Event::Changed(id)));
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 9,
                minute: 15
            })
        );
        key(&mut ui, ap, Key::Down);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 21,
                minute: 15
            })
        );
        // Enter activates it as any button.
        key(&mut ui, ap, Key::Enter);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 9,
                minute: 15
            })
        );
    }

    #[test]
    fn set_time_and_set_twelve_hour_raise_no_event() {
        let (mut ui, id) = entry(false, 6, 0);
        assert!(ui.set_time(
            id,
            Time {
                hour: 13,
                minute: 20
            }
        ));
        assert!(ui.set_twelve_hour(id, true));
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 13,
                minute: 20
            })
        );
        assert_eq!(shown(&ui, id), ("1".into(), "20".into(), Some("PM".into())));
        assert!(!ui.set_time(Ui::ROOT, Time::default()));
        assert!(!ui.set_twelve_hour(Ui::ROOT, true));
    }

    #[test]
    fn a_change_by_the_person_raises_changed() {
        let (mut ui, id) = entry(false, 6, 0);
        let [h, m, _] = parts(&ui, id);
        assert_eq!(key(&mut ui, h, Key::Up), Some(Event::Changed(id)));
        assert_eq!(key(&mut ui, m, Key::Down), Some(Event::Changed(id)));
        // The keys a field leaves to the window move the focus.
        assert_eq!(key(&mut ui, h, Key::Tab), None);
        assert_eq!(ui.focus, Some(m));
    }

    #[test]
    fn set_time_clamps_an_hour_above_23_and_a_minute_above_59() {
        let (mut ui, id) = entry(false, 99, 99);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 23,
                minute: 59
            })
        );
        ui.set_time(
            id,
            Time {
                hour: 24,
                minute: 60,
            },
        );
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 23,
                minute: 59
            })
        );
    }

    #[test]
    fn the_wheel_over_a_field_steps_it() {
        let (mut ui, id) = entry(false, 10, 10);
        let [_, m, _] = parts(&ui, id);
        let r = ui.widget(m).rect;
        let (x, y) = (r.x + 2.0, r.y + r.h / 2.0);
        assert_eq!(ui.pointer_wheel(x, y, 0, -120), Some(Event::Changed(id)));
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 10,
                minute: 11
            }),
            "up a step"
        );
        assert_eq!(ui.focus, Some(m));
        ui.pointer_wheel(x, y, 0, 120);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 10,
                minute: 10
            })
        );
    }

    #[test]
    fn the_minus_and_the_plus_at_a_fields_end_step_it() {
        let (mut ui, id) = entry(false, 10, 0);
        let [h, _, _] = parts(&ui, id);
        let r = ui.widget(h).rect;
        let y = r.y + r.h / 2.0;
        let plus = r.x + r.w - 1.0;
        let minus = r.x + r.w - r.h - 1.0;
        assert_eq!(
            ui.pointer_press(plus, y, PointerButton::Primary),
            Some(Event::Changed(id))
        );
        ui.pointer_release(plus, y, PointerButton::Primary);
        assert_eq!(
            ui.time(id),
            Some(Time {
                hour: 11,
                minute: 0
            })
        );
        ui.pointer_press(minus, y, PointerButton::Primary);
        ui.pointer_release(minus, y, PointerButton::Primary);
        ui.pointer_press(minus, y, PointerButton::Primary);
        ui.pointer_release(minus, y, PointerButton::Primary);
        assert_eq!(ui.time(id), Some(Time { hour: 9, minute: 0 }));
        // On its digits a press only focuses it.
        assert_eq!(ui.pointer_press(r.x + 2.0, y, PointerButton::Primary), None);
        assert_eq!(ui.focus, Some(h));
    }

    #[test]
    fn hours_minutes_and_am_pm_stay_left_to_right_when_mirrored() {
        let mut ui = Ui::new("Time", Theme::default(), true);
        let id = ui.time_entry(Ui::ROOT, &text(), true, Time { hour: 9, minute: 0 });
        ui.layout();
        let [h, m, ap] = parts(&ui, id);
        let x = |w| ui.widget(w).rect.x;
        assert!(x(h) < x(m) && x(m) < x(ap), "{} {} {}", x(h), x(m), x(ap));
    }
}
