//! The battery page drawn with athanor-sal (doc_bar.md, BR3): the charge and the time left from
//! UPower's display device, the power profile from the power-profiles interface, and the
//! screen brightness through logind's `SetBrightness`, as the GTK page shows them; and the
//! health and the charge limit of the battery that powers the machine (doc_control_center.md,
//! CC5), which show only where UPower reports them.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use athanor_sal::{Event, Kind, TextStyle, Ui, WidgetId};
use athanor_services::battery::{self, BatteryCommand, BatteryState, Profiles};
use tokio::sync::mpsc;

use super::widgets::{column, switch_row, Failure, Look};
use super::Turn;
use crate::bridge;
use crate::i18n::{tr, tr_with};
use crate::labels::profile_label;
pub use crate::labels::{note, percent_text};
use crate::Services;

thread_local! {
    static SERVICE: RefCell<Option<Rc<Service>>> = const { RefCell::new(None) };
}

/// The battery model of the process, which every page shows: the bar's popover on each output
/// and the control center's page.
struct Service {
    commands: mpsc::UnboundedSender<BatteryCommand>,
    /// The model's last state, which `bridge::follow` keeps current.
    state: RefCell<BatteryState>,
    /// Counts the states, so that a page shows one it has not seen.
    states: Cell<u64>,
    /// Counts the actions that did not complete: the model refused them or had ended.
    failures: Cell<u64>,
    backlight_root: PathBuf,
}

impl Service {
    fn get(services: &Services) -> Rc<Service> {
        if let Some(service) = SERVICE.with(|cell| cell.borrow().clone()) {
            return service;
        }
        let (states, commands) = services.battery.clone();
        let service = Rc::new(Service {
            commands,
            state: RefCell::new(BatteryState::default()),
            states: Cell::new(0),
            failures: Cell::new(0),
            backlight_root: services.backlight_root.clone(),
        });
        SERVICE.with(|cell| cell.replace(Some(service.clone())));
        // Weak: the thread-local owns the service.
        let weak = Rc::downgrade(&service);
        bridge::follow(states, move |state: &BatteryState| {
            let Some(service) = weak.upgrade() else {
                return;
            };
            if state.refused != service.state.borrow().refused {
                service.failed();
            }
            service.state.replace(state.clone());
            service.states.set(service.states.get() + 1);
        });
        service
    }

    fn failed(&self) {
        self.failures.set(self.failures.get() + 1);
    }

    fn send(&self, command: BatteryCommand) {
        if let Err(err) = self.commands.send(command) {
            tracing::warn!(error = %err, "the battery model did not take a command");
            // The channel is unbounded and the model coalesces what it reads, so a send
            // fails only when the model has ended: the action did not complete, as for a
            // refusal, and the page shows the state again.
            self.failed();
            self.states.set(self.states.get() + 1);
        }
    }
}

/// The widgets of the page in the surface's [`Ui`].
struct Ids {
    charge: WidgetId,
    note: WidgetId,
    health_section: WidgetId,
    capacity: WidgetId,
    cycles: WidgetId,
    /// The charge limit's switch.
    limit: WidgetId,
    profiles_section: WidgetId,
    profiles: Vec<(&'static str, WidgetId)>,
    brightness_section: WidgetId,
    /// None only if athanor-sal refused the slider's range, which is a constant.
    brightness: Option<WidgetId>,
    failure: Failure,
}

/// The battery page: one per surface, over the one model of the process. The surface adds it
/// to its widgets with [`Page::build`], calls [`Page::turn`] in each turn of its loop and hands
/// it every event with [`Page::event`].
pub struct Page {
    service: Rc<Service>,
    /// The state the page shows, and the last failure it said, or let go while off screen.
    seen: (u64, u64),
    /// A failure's note is on screen: a page built again, while the old one is, shows it too.
    noted: bool,
    /// The page is on screen: built, and not closed or discarded since.
    shown: bool,
    /// While a charge limit sent is unanswered, the model's count of answered limits when the
    /// hold began and the limits sent since: polkit's prompt can keep one for minutes, and
    /// meanwhile the switch stays where the person put it, whatever the model publishes, until
    /// the model has answered every one.
    limit_sent: Option<(u64, u64)>,
    ids: Option<Ids>,
}

impl Page {
    pub fn new(services: &Services) -> Page {
        Page {
            service: Service::get(services),
            seen: (0, 0),
            noted: false,
            shown: false,
            limit_sent: None,
            ids: None,
        }
    }

    /// The state the page shows: `battery` is `None` without a present battery, and then the
    /// surface hides what opens the page.
    pub fn state(&self) -> BatteryState {
        self.service.state.borrow().clone()
    }

    /// Adds the page's widgets as a column under `parent`, showing the model's state, and
    /// returns the column, the time left and a failure's note as secondary lines of `look`. A
    /// page built again, in a new [`Ui`], leaves the old one's widgets.
    pub fn build(&mut self, ui: &mut Ui, parent: WidgetId, look: &Look) -> WidgetId {
        let title = || TextStyle {
            weight: 600,
            ..TextStyle::default()
        };
        let page = column(ui, parent);
        let summary = column(ui, page);
        let charge = ui.add(summary, Kind::Label(String::new()));
        ui.set_text_style(charge, title());
        let note = ui.add(summary, Kind::Label(String::new()));
        look.note(ui, note);

        // Hidden until the model reports the battery that powers the machine: a desktop, and the
        // bar's fixture, have only the display device.
        let health_section = column(ui, page);
        ui.set_visible(health_section, false);
        let heading = ui.add(health_section, Kind::Label(tr("Battery health")));
        ui.set_text_style(heading, title());
        let capacity = ui.add(health_section, Kind::Label(String::new()));
        let cycles = ui.add(health_section, Kind::Label(String::new()));
        // Their texts change on their own, and the switch below stays the same.
        ui.set_key(capacity, "capacity");
        ui.set_key(cycles, "cycles");
        // Its own label tells the percentage, which changes too.
        let limit = switch_row(ui, health_section, "", false);
        ui.set_key(limit, "limit");

        // The profiles' radio buttons in a group named as the heading above them, so a screen
        // reader says "Power mode" with each; Tab still goes from one to the next (#1237). The
        // column inside spaces them, which a group does not take.
        let power_mode = tr("Power mode");
        let profiles_section = ui.add(page, Kind::Group(power_mode.clone()));
        let profiles_column = column(ui, profiles_section);
        ui.set_spacing(profiles_column, look.radio_gap);
        let heading = ui.add(profiles_column, Kind::Label(power_mode));
        ui.set_text_style(heading, title());
        let profiles = battery::PROFILE_NAMES
            .iter()
            .map(|&name| (name, ui.radio(profiles_column, &profile_label(name), false)))
            .collect();

        let brightness_section = column(ui, page);
        let heading = ui.add(brightness_section, Kind::Label(tr("Screen brightness")));
        ui.set_text_style(heading, title());
        let brightness = ui.slider(
            brightness_section,
            &tr("Screen brightness"),
            1.0,
            100.0,
            1.0,
            50.0,
        );
        if let Some(id) = brightness {
            // A drag goes on when the page is drawn again under it.
            ui.set_key(id, "brightness");
        }
        let failure = Failure::new(ui, page, look);
        if self.shown && self.service.failures.get() != self.seen.1 {
            self.noted |= failure.show(ui);
        } else if self.noted {
            failure.restore(ui);
        }
        self.ids = Some(Ids {
            charge,
            note,
            health_section,
            capacity,
            cycles,
            limit,
            profiles_section,
            profiles,
            brightness_section,
            brightness,
            failure,
        });
        self.shown = true;
        self.show(ui);
        page
    }

    /// Whether the model changed since the page last showed it: the surface calls
    /// [`Page::turn`] then.
    pub fn changed(&self) -> bool {
        (self.service.states.get(), self.service.failures.get()) != self.seen
    }

    /// Shows what changed since the last call: a new state, and a failure as the note under
    /// the page.
    pub fn turn(&mut self, ui: &mut Ui) -> Turn {
        let now = (self.service.states.get(), self.service.failures.get());
        if now == self.seen {
            return Turn::Unchanged;
        }
        let failed = now.1 != self.seen.1;
        self.show(ui);
        if let (true, Some(ids)) = (failed, &self.ids) {
            self.noted |= ids.failure.show(ui);
        }
        Turn::Updated
    }

    /// The page came on screen: the brightness keys change the backlight without a signal, so
    /// it is read again.
    pub fn opened(&mut self, ui: &mut Ui) {
        let backlight = battery::read_backlight(&self.service.backlight_root);
        self.service.state.borrow_mut().backlight = backlight;
        self.show(ui);
    }

    /// The page left the screen: a note says nothing of the actions to come.
    pub fn closed(&mut self, ui: &mut Ui) {
        self.discarded();
        if let Some(ids) = &self.ids {
            ids.failure.hide(ui);
        }
    }

    /// The surface that showed the page closed: a page built again shows no note.
    pub fn discarded(&mut self) {
        self.noted = false;
        self.shown = false;
    }

    /// Takes `event` if it is one of the page's widgets': whether it was.
    pub fn event(&mut self, ui: &mut Ui, event: &Event) -> bool {
        let Some(ids) = &self.ids else {
            return false;
        };
        match *event {
            Event::Selected(id) => {
                let Some(&(name, _)) = ids.profiles.iter().find(|(_, w)| *w == id) else {
                    return false;
                };
                self.service
                    .send(BatteryCommand::SetProfile(name.to_owned()));
                true
            }
            Event::Toggled(id) if id == ids.limit => {
                let answered = self.service.state.borrow().limit_answered;
                let (from, sent) = self.limit_sent.unwrap_or((answered, 0));
                let failures = self.service.failures.get();
                self.service
                    .send(BatteryCommand::SetChargeLimit(ui.is_active(id)));
                // A send fails only when the model has ended: then nothing will answer.
                self.limit_sent = (self.service.failures.get() == failures)
                    .then_some((from, sent.saturating_add(1)));
                true
            }
            Event::Changed(id) if Some(id) == ids.brightness => {
                let backlight = self.service.state.borrow().backlight.clone();
                if let (Some(backlight), Some(percent)) = (backlight, ui.value(id)) {
                    self.service.send(BatteryCommand::SetBrightness {
                        raw: backlight.raw(percent),
                        device: backlight.name,
                    });
                }
                true
            }
            _ => false,
        }
    }

    fn show(&mut self, ui: &mut Ui) {
        self.seen = (self.service.states.get(), self.service.failures.get());
        let (Some(ids), status) = (&self.ids, self.service.state.borrow()) else {
            return;
        };
        // Settings' Power page shows the page on a machine with no battery too: the power mode
        // and the brightness do not need one.
        ui.set_visible(ids.charge, status.battery.is_some());
        let note = status.battery.as_ref().and_then(note);
        if let Some(battery) = &status.battery {
            ui.set_text(ids.charge, &percent_text(battery.percent));
        }
        ui.set_text(ids.note, note.as_deref().unwrap_or(""));
        ui.set_visible(ids.note, note.is_some());

        let capacity = status.health.and_then(|health| health.capacity);
        let cycles = status.health.and_then(|health| health.cycles);
        ui.set_visible(
            ids.health_section,
            status.health.is_some() || status.charge_limit.is_some(),
        );
        ui.set_visible(ids.capacity, capacity.is_some());
        if let Some(capacity) = capacity {
            let text = tr_with(
                "Maximum capacity: {percent}",
                "percent",
                &percent_text(capacity),
            );
            ui.set_text(ids.capacity, &text);
        }
        ui.set_visible(ids.cycles, cycles.is_some());
        if let Some(cycles) = cycles {
            let text = tr_with("Charge cycles: {count}", "count", &cycles.to_string());
            ui.set_text(ids.cycles, &text);
        }
        ui.set_visible(ids.limit, status.charge_limit.is_some());
        if let Some(limit) = status.charge_limit {
            let end = percent_text(f64::from(limit.end));
            ui.set_text(
                ids.limit,
                &tr_with("Limit charge to {percent}", "percent", &end),
            );
            if self
                .limit_sent
                .is_some_and(|(from, sent)| status.limit_answered.wrapping_sub(from) >= sent)
            {
                self.limit_sent = None;
            }
            // Set both ways, so a refused change goes back to the state that stands.
            if self.limit_sent.is_none() {
                ui.set_active(ids.limit, limit.enabled);
            }
        }

        ui.set_visible(ids.profiles_section, status.profiles.is_some());
        if let Some(Profiles { offered, active }) = &status.profiles {
            for &(name, radio) in &ids.profiles {
                ui.set_visible(radio, offered.contains(&name));
                if name == active.as_str() {
                    ui.set_active(radio, true);
                }
            }
        }
        ui.set_visible(ids.brightness_section, status.backlight.is_some());
        if let Some(backlight) = &status.backlight {
            if let Some(slider) = ids.brightness {
                ui.set_value(slider, backlight.percent());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use athanor_sal::Theme;
    use athanor_services::battery::{Backlight, Battery, Charge, ChargeLimit, Health};

    use super::*;

    fn page() -> (Page, mpsc::UnboundedReceiver<BatteryCommand>) {
        let (commands, received) = mpsc::unbounded_channel();
        let service = Rc::new(Service {
            commands,
            state: RefCell::new(BatteryState::default()),
            states: Cell::new(0),
            failures: Cell::new(0),
            backlight_root: PathBuf::from("/nonexistent"),
        });
        let page = Page {
            service,
            seen: (0, 0),
            noted: false,
            shown: false,
            limit_sent: None,
            ids: None,
        };
        (page, received)
    }

    fn publish(page: &Page, state: BatteryState) {
        let service = &page.service;
        if state.refused != service.state.borrow().refused {
            service.failed();
        }
        service.state.replace(state);
        service.states.set(service.states.get() + 1);
    }

    fn laptop() -> BatteryState {
        BatteryState {
            battery: Some(Battery {
                percent: 72.4,
                charge: Charge::Discharging,
                seconds: Some(3 * 3600 + 20 * 60),
            }),
            profiles: Some(Profiles {
                offered: vec!["power-saver", "balanced"],
                active: "balanced".into(),
            }),
            backlight: Some(Backlight {
                name: "intel_backlight".into(),
                max: 1000,
                level: 600,
            }),
            refused: 0,
            ..Default::default()
        }
    }

    #[test]
    fn the_page_shows_the_charge_the_profiles_offered_and_the_brightness() {
        let (mut page, _) = page();
        let mut ui = Ui::new("Battery", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &Look::plain());
        assert!(!page.changed());
        assert_eq!(page.turn(&mut ui), Turn::Unchanged, "nothing new");
        publish(&page, laptop());
        assert!(page.changed(), "the bar polls this at each turn (#2009)");
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(!page.changed());
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        assert!(matches!(&ui.widget(ids.charge).kind, Kind::Label(t) if t == "72 %"));
        assert!(matches!(&ui.widget(ids.note).kind, Kind::Label(t) if t == "3 h 20 min left"));
        assert_eq!(ui.widget(ids.note).text_style(), &Look::plain().caption);
        let shown: Vec<_> = ids
            .profiles
            .iter()
            .map(|&(name, id)| (name, ui.is_visible(id), ui.is_active(id)))
            .collect();
        assert_eq!(
            shown,
            [
                ("power-saver", true, false),
                ("balanced", true, true),
                ("performance", false, false)
            ]
        );
        assert_eq!(ids.brightness.and_then(|s| ui.value(s)), Some(60.0));
        assert!(matches!(
            &ui.widget(ids.profiles_section).kind,
            Kind::Group(name) if name == "Power mode"
        ));
        assert!(ids.profiles.iter().all(|&(_, id)| {
            let column = ui.widget(id).parent;
            column.and_then(|c| ui.widget(c).parent) == Some(ids.profiles_section)
        }));
        // The visible heading, the column's first widget, says the group's name.
        let column = ui.widget(ids.profiles_section).children[0];
        let heading = ui.widget(column).children[0];
        assert!(matches!(&ui.widget(heading).kind, Kind::Label(t) if t == "Power mode"));

        // A desktop: no profiles daemon, no backlight.
        publish(
            &page,
            BatteryState {
                profiles: None,
                backlight: None,
                ..laptop()
            },
        );
        page.turn(&mut ui);
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        assert!(!ui.is_visible(ids.profiles_section));
        assert!(!ui.is_visible(ids.brightness_section));
    }

    /// The battery ages by itself over the switch of its limit.
    #[test]
    fn another_charge_cycle_leaves_the_charge_limit_the_same() {
        crate::sal::keeps_its_controls(|aged| {
            let (mut page, _) = page();
            let (capacity, cycles) = if aged { (90.0, 201) } else { (91.0, 200) };
            publish(
                &page,
                BatteryState {
                    health: Some(Health {
                        capacity: Some(capacity),
                        cycles: Some(cycles),
                    }),
                    charge_limit: Some(ChargeLimit {
                        enabled: true,
                        start: 75,
                        end: 80,
                    }),
                    ..laptop()
                },
            );
            let mut ui = Ui::new("Battery", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &Look::plain());
            let limit = page.ids.expect("built").limit;
            (ui, vec![limit])
        });
    }

    #[test]
    fn a_drag_of_the_brightness_goes_on_when_the_page_is_drawn_again() {
        crate::sal::keeps_a_drag(|| {
            let (mut page, _) = page();
            publish(&page, laptop());
            let mut ui = Ui::new("Battery", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &Look::plain());
            let slider = page.ids.and_then(|ids| ids.brightness);
            (ui, slider.expect("a slider"))
        });
    }

    /// The switch's name says the percentage: with another one it is the same switch.
    #[test]
    fn another_percentage_leaves_the_charge_limit_the_same() {
        crate::sal::keeps_its_controls(|raised| {
            let mut ui = Ui::new("Battery", Theme::default(), false);
            let (mut page, _received, limit) = limited_page(&mut ui, true);
            if raised {
                let mut state = limit_state(true, 0);
                if let Some(limit) = &mut state.charge_limit {
                    limit.end = 90;
                }
                publish(&page, state);
                assert_eq!(page.turn(&mut ui), Turn::Updated);
            }
            (ui, vec![limit])
        });
    }

    #[test]
    fn the_persons_choices_go_to_the_model_and_a_refusal_shows_the_note() {
        let (mut page, mut received) = page();
        let mut ui = Ui::new("Battery", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &Look::plain());
        publish(&page, laptop());
        page.turn(&mut ui);
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        let (saver, slider, note) = (ids.profiles[0].1, ids.brightness, ids.failure.note);

        let event = ui.activate(saver).expect("a radio is chosen");
        assert!(page.event(&mut ui, &event));
        assert!(matches!(
            received.try_recv(),
            Ok(BatteryCommand::SetProfile(p)) if p == "power-saver"
        ));
        let slider = slider.expect("a slider");
        let event = ui.set_value(slider, 30.0).expect("the slider moves");
        assert!(page.event(&mut ui, &event));
        assert!(matches!(
            received.try_recv(),
            Ok(BatteryCommand::SetBrightness { device, raw: 300 }) if device == "intel_backlight"
        ));
        assert!(
            !page.event(&mut ui, &Event::Clicked(Ui::ROOT)),
            "not the page's"
        );

        // The model refused: the state comes back with the active profile, and the note shows.
        assert!(!ui.is_visible(note));
        publish(
            &page,
            BatteryState {
                refused: 1,
                ..laptop()
            },
        );
        page.turn(&mut ui);
        assert!(ui.is_visible(note));
        assert!(ui.is_active(page.ids.as_ref().map_or(saver, |ids| ids.profiles[1].1)));
        page.closed(&mut ui);
        assert!(!ui.is_visible(note));
    }

    /// The page with a battery whose limit is `enabled`, built in `ui`, and the limit's switch.
    fn limited_page(
        ui: &mut Ui,
        enabled: bool,
    ) -> (Page, mpsc::UnboundedReceiver<BatteryCommand>, WidgetId) {
        let (mut page, received) = page();
        page.build(ui, Ui::ROOT, &Look::plain());
        publish(&page, limit_state(enabled, 0));
        page.turn(ui);
        let limit = page.ids.as_ref().map(|ids| ids.limit).expect("built");
        (page, received, limit)
    }

    fn limit_state(enabled: bool, refused: u32) -> BatteryState {
        BatteryState {
            charge_limit: Some(ChargeLimit {
                enabled,
                start: 75,
                end: 80,
            }),
            refused,
            ..laptop()
        }
    }

    /// The model's state once it has finished `answered` limits, the last leaving `enabled`,
    /// with `refused` commands refused.
    fn answered(enabled: bool, answered: u64, refused: u32) -> BatteryState {
        BatteryState {
            limit_answered: answered,
            ..limit_state(enabled, refused)
        }
    }

    /// Toggles the limit's switch once for each of `values`, each sent to the model.
    fn toggle(
        page: &mut Page,
        ui: &mut Ui,
        received: &mut mpsc::UnboundedReceiver<BatteryCommand>,
        limit: WidgetId,
        values: &[bool],
    ) {
        for &on in values {
            let event = ui.activate(limit).expect("the switch turns");
            assert!(page.event(ui, &event));
            assert_eq!(received.try_recv(), Ok(BatteryCommand::SetChargeLimit(on)));
        }
    }

    #[test]
    fn on_then_off_holds_off_through_a_charge_and_the_landing_of_on() {
        let mut ui = Ui::new("Battery", Theme::default(), false);
        let (mut page, mut received, limit) = limited_page(&mut ui, false);
        toggle(&mut page, &mut ui, &mut received, limit, &[true, false]);
        // A charge tick while on is in flight: the model still shows off.
        publish(&page, answered(false, 0, 0));
        page.turn(&mut ui);
        assert!(!ui.is_active(limit));
        // On lands; off is still to come.
        publish(&page, answered(true, 1, 0));
        page.turn(&mut ui);
        assert!(!ui.is_active(limit), "off is still on its way");
        publish(&page, answered(false, 2, 0));
        page.turn(&mut ui);
        assert!(!ui.is_active(limit));
        publish(&page, answered(true, 2, 0));
        page.turn(&mut ui);
        assert!(ui.is_active(limit), "every limit answered: the model shows");
    }

    #[test]
    fn an_earlier_limits_refusal_does_not_answer_the_last() {
        let mut ui = Ui::new("Battery", Theme::default(), false);
        let (mut page, mut received, limit) = limited_page(&mut ui, false);
        // On runs; off waits and on replaces it.
        toggle(
            &mut page,
            &mut ui,
            &mut received,
            limit,
            &[true, false, true],
        );
        publish(&page, answered(false, 1, 0));
        page.turn(&mut ui);
        assert!(ui.is_active(limit), "the replaced off is not the last");
        // The first on is refused while the last waits.
        publish(&page, answered(false, 2, 1));
        page.turn(&mut ui);
        assert!(ui.is_active(limit), "the last on is still on its way");
        publish(&page, answered(true, 3, 1));
        page.turn(&mut ui);
        assert!(ui.is_active(limit));
        publish(&page, answered(false, 3, 1));
        page.turn(&mut ui);
        assert!(
            !ui.is_active(limit),
            "every limit answered: the model shows"
        );
    }

    #[test]
    fn another_commands_refusal_leaves_a_sent_limit_as_set() {
        let mut ui = Ui::new("Battery", Theme::default(), false);
        let (mut page, _received, limit) = limited_page(&mut ui, false);
        let event = ui.activate(limit).expect("the switch turns on");
        assert!(page.event(&mut ui, &event));
        // The brightness is refused while polkit asks for the limit.
        publish(&page, limit_state(false, 1));
        page.turn(&mut ui);
        assert!(ui.is_active(limit), "only the limit's refusal answers it");
        publish(
            &page,
            BatteryState {
                limit_answered: 1,
                ..limit_state(false, 2)
            },
        );
        page.turn(&mut ui);
        assert!(!ui.is_active(limit), "the limit's own refusal does");
    }

    #[test]
    fn the_last_limit_sent_holds_until_the_model_reaches_it() {
        let mut ui = Ui::new("Battery", Theme::default(), false);
        let (mut page, mut received, limit) = limited_page(&mut ui, false);
        for on in [true, false] {
            let event = ui.activate(limit).expect("the switch turns");
            assert!(page.event(&mut ui, &event));
            assert_eq!(received.try_recv(), Ok(BatteryCommand::SetChargeLimit(on)));
        }
        // On lands first, while off waits: the switch stays off.
        publish(&page, answered(true, 1, 0));
        page.turn(&mut ui);
        assert!(!ui.is_active(limit), "off is still on its way");
        publish(&page, answered(false, 2, 0));
        page.turn(&mut ui);
        assert!(!ui.is_active(limit));
        // Answered: the switch follows the model again.
        publish(&page, answered(true, 2, 0));
        page.turn(&mut ui);
        assert!(ui.is_active(limit), "a limit changed elsewhere shows");
    }

    #[test]
    fn a_sent_limit_keeps_its_switch_until_the_model_answers() {
        let (mut page, mut received) = page();
        let mut ui = Ui::new("Battery", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &Look::plain());
        let limited = |enabled, percent| BatteryState {
            battery: Some(Battery {
                percent,
                charge: Charge::Discharging,
                seconds: None,
            }),
            charge_limit: Some(ChargeLimit {
                enabled,
                start: 75,
                end: 80,
            }),
            ..laptop()
        };
        publish(&page, limited(false, 72.0));
        page.turn(&mut ui);
        let limit = page.ids.as_ref().map(|ids| ids.limit).expect("built");

        let event = ui.activate(limit).expect("the switch turns on");
        assert!(page.event(&mut ui, &event));
        assert!(matches!(
            received.try_recv(),
            Ok(BatteryCommand::SetChargeLimit(true))
        ));
        // The charge moves while polkit asks: the switch stays on.
        publish(&page, limited(false, 71.0));
        page.turn(&mut ui);
        assert!(ui.is_active(limit), "a new charge is not an answer");
        // The limit lands.
        publish(
            &page,
            BatteryState {
                limit_answered: 1,
                ..limited(true, 71.0)
            },
        );
        page.turn(&mut ui);
        assert!(ui.is_active(limit));

        // Turned off and refused: back on, and then it follows the model again.
        let event = ui.activate(limit).expect("the switch turns off");
        assert!(page.event(&mut ui, &event));
        publish(
            &page,
            BatteryState {
                refused: 1,
                limit_answered: 2,
                ..limited(true, 70.0)
            },
        );
        page.turn(&mut ui);
        assert!(ui.is_active(limit), "the refusal answers");
        publish(
            &page,
            BatteryState {
                limit_answered: 2,
                ..limited(false, 70.0)
            },
        );
        page.turn(&mut ui);
        assert!(!ui.is_active(limit), "a limit changed elsewhere shows");
    }

    #[test]
    fn the_health_and_the_charge_limit_show_where_upower_reports_them() {
        let (mut page, mut received) = page();
        let mut ui = Ui::new("Battery", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &Look::plain());
        publish(&page, laptop());
        page.turn(&mut ui);
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        let (section, capacity, cycles, limit) =
            (ids.health_section, ids.capacity, ids.cycles, ids.limit);
        assert!(!ui.is_visible(section), "the display device alone");

        let worn = BatteryState {
            health: Some(Health {
                capacity: Some(87.5),
                cycles: Some(120),
            }),
            charge_limit: Some(ChargeLimit {
                enabled: false,
                start: 75,
                end: 80,
            }),
            ..laptop()
        };
        publish(&page, worn.clone());
        page.turn(&mut ui);
        assert!(ui.is_visible(section));
        assert!(
            matches!(&ui.widget(capacity).kind, Kind::Label(t) if t == "Maximum capacity: 88 %")
        );
        assert!(matches!(&ui.widget(cycles).kind, Kind::Label(t) if t == "Charge cycles: 120"));
        assert!(matches!(
            &ui.widget(limit).kind,
            Kind::Switch { label, active: false, .. } if label == "Limit charge to 80 %"
        ));

        let event = ui.activate(limit).expect("the switch turns on");
        assert!(page.event(&mut ui, &event));
        assert!(matches!(
            received.try_recv(),
            Ok(BatteryCommand::SetChargeLimit(true))
        ));
        // Refused: the switch goes back off with the state that stands.
        publish(
            &page,
            BatteryState {
                refused: 1,
                limit_answered: 1,
                ..worn
            },
        );
        page.turn(&mut ui);
        assert!(!ui.is_active(limit));

        // Cycles unknown and no limit: only the capacity shows.
        publish(
            &page,
            BatteryState {
                health: Some(Health {
                    capacity: Some(87.5),
                    cycles: None,
                }),
                ..laptop()
            },
        );
        page.turn(&mut ui);
        assert!(ui.is_visible(section) && ui.is_visible(capacity));
        assert!(!ui.is_visible(cycles) && !ui.is_visible(limit));
    }

    #[test]
    fn a_note_shown_stays_in_the_page_built_again_until_its_surface_closes() {
        let note = |page: &Page| page.ids.as_ref().map(|ids| ids.failure.note);
        let (mut page, _) = page();
        let mut ui = Ui::new("Battery", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &Look::plain());
        publish(&page, laptop());
        page.turn(&mut ui);
        publish(
            &page,
            BatteryState {
                refused: 1,
                ..laptop()
            },
        );
        page.turn(&mut ui);

        // The note grew the popover, which the bar builds again at its new size.
        let mut again = Ui::new("Battery", Theme::default(), false);
        page.build(&mut again, Ui::ROOT, &Look::plain());
        assert_eq!(note(&page).map(|id| again.is_visible(id)), Some(true));

        // The popover closed: the next one starts without the note.
        page.discarded();
        let mut next = Ui::new("Battery", Theme::default(), false);
        page.build(&mut next, Ui::ROOT, &Look::plain());
        assert_eq!(note(&page).map(|id| next.is_visible(id)), Some(false));
    }

    /// The surface builds the page again on its own, as for a new height, before `turn` saw the
    /// refusal. One that came while the page was closed is another surface's to say.
    #[test]
    fn a_refusal_just_before_the_surface_builds_the_page_again_is_said() {
        let (mut page, _) = page();
        publish(&page, laptop());
        let build = |page: &mut Page| {
            let mut ui = Ui::new("Battery", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &Look::plain());
            let note = page.ids.as_ref().map(|ids| ui.is_visible(ids.failure.note));
            let said = ui.announcement().map(|(text, _)| text.to_owned());
            (ui, note, said)
        };
        build(&mut page);
        page.service.failed();
        let (mut again, note, said) = build(&mut page);
        assert_eq!(note, Some(true));
        assert_eq!(said, Some(tr("The action did not complete.")));
        assert_eq!(page.turn(&mut again), Turn::Unchanged, "said once");

        page.discarded();
        page.service.failed();
        let (_, note, said) = build(&mut page);
        assert_eq!((note, said), (Some(false), None));
    }
}
