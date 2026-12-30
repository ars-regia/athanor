//! The bar's accessibility menu (doc_bar.md, BR3), as the GTK bar's `ui/accessibility.rs` was:
//! high contrast; the screen reader with its GNOME key; with the compositor's state, the
//! magnifier, inverted colours and the colour filter, whose keys it relays to the compositor
//! (AX10); and the keyboard aids (AX11), whose state the button shows beside its icon and whose
//! offer the menu accepts.

use std::rc::Rc;

use athanor_bar::i18n::{tr, tr_with};
use athanor_bar::magnifier::Unmet;
use athanor_bar::{a11y_filter, magnifier, night_light, reduced_motion, screen_reader};
use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_style::appearance::{self, Appearance};
use athanor_sulphur_client::{theme, Accessibility, Client, Event as Compositor, ScreenFilter};
use gio::prelude::SettingsExt;

use super::aids;
use super::{Cx, Module, Reply, Start, Wake, Wakeup, ICON};
use crate::ui::look;

/// The filters a user can choose. `Unknown` is read, never offered.
const FILTERS: [ScreenFilter; 5] = [
    ScreenFilter::None,
    ScreenFilter::Greyscale,
    ScreenFilter::Protanopia,
    ScreenFilter::Deuteranopia,
    ScreenFilter::Tritanopia,
];

fn filter_label(filter: ScreenFilter) -> String {
    match filter {
        ScreenFilter::Greyscale => tr("Greyscale"),
        ScreenFilter::Protanopia => tr("Red-green (protanopia)"),
        ScreenFilter::Deuteranopia => tr("Green-red (deuteranopia)"),
        ScreenFilter::Tritanopia => tr("Blue-yellow (tritanopia)"),
        ScreenFilter::None | ScreenFilter::Unknown => tr("No colour filter"),
    }
}

struct AccessModule {
    client: Option<Rc<Client>>,
    /// One keyboard aids' service for the bar: a notice is announced once.
    aids: aids::Service,
    /// What the button showed beside its icon at the last drawing.
    shown: String,
    /// The screen reader's key; without it, no row.
    reader_key: Option<gio::Settings>,
    /// The magnifier's key, followed for the compositor (doc_accessibility.md AX10).
    magnifier_key: Option<gio::Settings>,
    /// The inversion and the filter's keys, followed for the compositor (AX10).
    filter_keys: Option<gio::Settings>,
    /// Night light's relay (decision 37), without the schema or the compositor, none.
    night_light: Option<night_light::Relay>,
    /// The open menu's widgets.
    open: Option<Widgets>,
    /// The last change the open menu could not make, in words.
    failed: Option<String>,
    /// `failed` is not yet read to a screen reader: it is read once, not at every rebuild.
    unread: bool,
    /// The compositor's state as the switches ask for it, for the menu drawn again before the
    /// compositor says that it changed.
    asked: Option<Accessibility>,
}

pub fn new(start: &Start) -> Option<Box<dyn Module>> {
    let client = start.client.cloned();
    let aids = aids::Service::default();
    let mut magnifier_key = None;
    let mut filter_keys = None;
    let mut night_light = None;
    if let Some(client) = &client {
        // athanor-sulphur's manager is bound at the first watch, before the magnifier's key
        // is sent; the keyboard aids' start asks for it.
        aids.start(client);
        magnifier_key = follow_magnifier(client);
        filter_keys = follow_filter(client);
        // AX9: `enable-animations` reaches the compositor now and at each change (decision 37).
        let weak = Rc::downgrade(client);
        reduced_motion::follow(move |reduced| {
            let Some(client) = weak.upgrade() else {
                return;
            };
            if let Err(err) = client.set_reduced_motion(reduced) {
                tracing::info!(error = %err, "the reduced-motion setting cannot reach the compositor");
            }
        });
        night_light = night_light::Relay::start(client);
    }
    let reader_key = screen_reader::settings(gio::SettingsSchemaSource::default().as_ref(), None);
    if reader_key.is_none() {
        tracing::warn!(
            "{} has no {}; the screen reader row is hidden",
            screen_reader::SCHEMA,
            screen_reader::KEY
        );
    }
    if let Some(key) = &reader_key {
        follow_reader(key, start.wake);
    }
    Some(Box::new(AccessModule {
        client,
        aids,
        shown: String::new(),
        reader_key,
        magnifier_key,
        filter_keys,
        night_light,
        open: None,
        failed: None,
        unread: false,
        asked: None,
    }))
}

/// Wakes the bar when the screen reader's key changes, by the menu or elsewhere: the open menu
/// shows it. High contrast needs no such call, since the bar draws all again as it changes.
fn follow_reader(key: &gio::Settings, wake: &Wake) {
    let wake = wake.clone();
    key.connect_changed(Some(screen_reader::KEY), move |_, _| wake(Wakeup::Changed));
}

/// The inversion and the filter's keys (AX10): cosmic-comp's filter file is copied into them
/// once, then they are sent to the compositor now and at each change. `None` without the
/// schema.
fn follow_filter(client: &Rc<Client>) -> Option<gio::Settings> {
    let Some(keys) = a11y_filter::settings(gio::SettingsSchemaSource::default().as_ref(), None)
    else {
        tracing::warn!(
            "{} is not installed; the colour filter rows switch the compositor alone",
            a11y_filter::SCHEMA
        );
        return None;
    };
    a11y_filter::migrate(
        &keys,
        athanor_sulphur_client::accessibility::cosmic_screen_filter,
    );
    let weak = Rc::downgrade(client);
    a11y_filter::follow(&keys, move |inverted, filter| {
        let sent = weak
            .upgrade()
            .map(|client| client.set_screen_filter(inverted, filter));
        if let Some(Err(err)) = sent {
            tracing::info!(error = %err, "the colour filter's keys cannot reach the compositor");
        }
    });
    Some(keys)
}

/// The magnifier's key (doc_accessibility.md AX10): true at the start turns the magnifier on,
/// and each change is sent to the compositor. `None` without the schema.
fn follow_magnifier(client: &Rc<Client>) -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(magnifier::SCHEMA, true);
    if !schema.is_some_and(|schema| schema.has_key(magnifier::KEY)) {
        tracing::warn!(
            "{} has no {}; the magnifier row switches the compositor alone",
            magnifier::SCHEMA,
            magnifier::KEY
        );
        return None;
    }
    let settings = gio::Settings::new(magnifier::SCHEMA);
    let weak = Rc::downgrade(client);
    magnifier::follow(&settings, move |enabled| {
        if let Some(Err(err)) = weak.upgrade().map(|client| client.set_magnifier(enabled)) {
            tracing::info!(error = %err, enabled, "the magnifier's key cannot reach the compositor");
        }
    });
    Some(settings)
}

/// The menu's widgets.
struct Widgets {
    high_contrast: WidgetId,
    /// Without the screen reader's key, none.
    reader: Option<WidgetId>,
    /// Without the compositor's state, none.
    magnifier: Option<WidgetId>,
    inverted: Option<WidgetId>,
    filters: Vec<(WidgetId, ScreenFilter)>,
    /// The offer's button, while the keyboard aids offer one.
    accept: Option<WidgetId>,
    /// The line of the change the menu could not make.
    failed: Option<WidgetId>,
}

/// What the menu shows: the screen reader's key, the compositor's state and the keyboard aid
/// offered.
struct State<'a> {
    reader: Option<&'a gio::Settings>,
    compositor: Option<Accessibility>,
    offer: Option<athanor_sulphur_client::KeyboardAid>,
    /// The last change the menu could not make, in words.
    failed: Option<String>,
}

/// The menu: high contrast, the screen reader with its key, the magnifier, inverted colours
/// and the colour filter with the compositor's state, and the keyboard aid offered with its
/// button. The line of a failure is on the side the menu grows to, where it moves no switch.
fn menu(cx: &Cx, state: &State) -> (Ui, Widgets) {
    let (mut ui, frame) = look::popover(&tr("Accessibility"), cx.theme.clone(), cx.rtl, cx.top);
    let line = |ui: &mut Ui| {
        let message = state.failed.as_ref()?;
        let label = ui.add(frame, Kind::Label(message.clone()));
        look::note(ui, label);
        Some(label)
    };
    let above = if cx.top { None } else { line(&mut ui) };
    let high_contrast = ui.switch(
        frame,
        &tr("High contrast"),
        Appearance::read().high_contrast,
    );
    // Keys, so that a press or a held Space follows its control to the menu drawn again.
    ui.set_key(high_contrast, "high-contrast");
    let reader = state
        .reader
        .map(|key| ui.switch(frame, &tr("Screen reader"), key.boolean(screen_reader::KEY)));
    let (mut magnifier, mut inverted, mut filters) = (None, None, Vec::new());
    if let Some(compositor) = state.compositor {
        magnifier = Some(ui.switch(frame, &tr("Magnifier"), compositor.magnifier));
        inverted = Some(ui.switch(frame, &tr("Invert colours"), compositor.inverted));
        let heading = ui.add(frame, Kind::Label(tr("Colour filter")));
        look::note(&mut ui, heading);
        let group = ui.add(frame, Kind::Column);
        for filter in FILTERS {
            let radio = ui.radio(group, &filter_label(filter), filter == compositor.filter);
            filters.push((radio, filter));
        }
    }
    let accept = state.offer.map(|aid| {
        let row = ui.add(frame, Kind::Row);
        ui.add(row, Kind::Label(aids::offer_text(aid)));
        ui.add(row, Kind::Button(tr("Turn on")))
    });
    let failed = if cx.top { line(&mut ui) } else { above };
    let switches = [
        (reader, "reader"),
        (magnifier, "magnifier"),
        (inverted, "inverted"),
    ];
    for (widget, key) in switches.into_iter().chain([(accept, "accept")]) {
        if let Some(widget) = widget {
            ui.set_key(widget, key);
        }
    }
    for (radio, filter) in &filters {
        // By the filter itself: its words change with the language.
        ui.set_key(*radio, format!("{filter:?}"));
    }
    let widgets = Widgets {
        high_contrast,
        reader,
        magnifier,
        inverted,
        filters,
        accept,
        failed,
    };
    (ui, widgets)
}

impl Widgets {
    /// Sets the compositor's switches and the filter to `state` without raising events, or asks
    /// for the menu to be drawn again.
    fn show(&self, ui: &mut Ui, state: Accessibility) -> Reply {
        for (widget, on) in [
            (self.magnifier, state.magnifier),
            (self.inverted, state.inverted),
        ] {
            if let Some(widget) = widget {
                ui.set_active(widget, on);
            }
        }
        for (radio, filter) in &self.filters {
            if *filter == state.filter {
                ui.set_active(*radio, true);
                return Reply::Stay;
            }
        }
        // No choice can be taken back in place under a filter that has no name here.
        match self.screen_filter(ui) {
            Some(_) => Reply::Reopen,
            None => Reply::Stay,
        }
    }

    /// The filter chosen, with whether colours are inverted, as the compositor takes them.
    fn screen_filter(&self, ui: &Ui) -> Option<(bool, ScreenFilter)> {
        let inverted = self.inverted.is_some_and(|widget| ui.is_active(widget));
        self.filters
            .iter()
            .find(|(radio, _)| ui.is_active(*radio))
            .map(|(_, filter)| (inverted, *filter))
    }

    /// The compositor's state as the switches show it; no filter is chosen under one that has no
    /// name here.
    fn state(&self, ui: &Ui) -> Option<Accessibility> {
        let magnifier = ui.is_active(self.magnifier?);
        let chosen = self.filters.iter().find(|(radio, _)| ui.is_active(*radio));
        Some(Accessibility {
            magnifier,
            inverted: self.inverted.is_some_and(|widget| ui.is_active(widget)),
            filter: chosen.map_or(ScreenFilter::Unknown, |(_, filter)| *filter),
            ..Accessibility::default()
        })
    }
}

impl AccessModule {
    /// Keeps what could not be changed, for the menu drawn again with the switches as they are,
    /// or as `asked` when the compositor took the change and only its key was not written.
    fn unmet(&mut self, name: &str, unmet: &Unmet, asked: Option<Accessibility>) -> Reply {
        match unmet {
            Unmet::Refused(_) => self.not_changed(name),
            Unmet::NotSaved(_) => {
                self.asked = asked;
                self.say_failed(tr_with(
                    "“{name}” changed, but the setting was not saved.",
                    "name",
                    name,
                ))
            }
        }
    }

    /// What the menu drawn now shows: what was just asked for, else what the compositor `said`.
    fn shown_once(&mut self, said: Option<Accessibility>) -> Option<Accessibility> {
        self.asked.take().or(said)
    }

    fn not_changed(&mut self, name: &str) -> Reply {
        self.say_failed(tr_with("“{name}” could not be changed.", "name", name))
    }

    /// `apply` may fail after it wrote the key, on what it writes next: with the contrast `now`
    /// as asked there is nothing to say.
    fn contrast_failed(&mut self, on: bool, now: bool) -> Reply {
        if on == now {
            return Reply::Stay;
        }
        self.not_changed(&tr("High contrast"))
    }

    fn say_failed(&mut self, message: String) -> Reply {
        self.failed = Some(message);
        self.unread = true;
        Reply::Reopen
    }
}

impl Module for AccessModule {
    fn tick(&mut self) {
        if let Some(relay) = &self.night_light {
            relay.tick();
        }
    }

    fn button(&mut self, cx: &mut Cx, ui: &mut Ui, group: WidgetId) -> Option<WidgetId> {
        // The keyboard aids' state beside the icon (AX11).
        self.shown = self.aids.shown();
        let name = tr("Accessibility");
        let icon = "preferences-desktop-accessibility-symbolic";
        let button = match cx.icons.image(icon, ICON, cx.scale) {
            Some(image) if !self.shown.is_empty() => {
                let button =
                    ui.labelled_button(group, &name, Some(image), f32::from(ICON), &self.shown);
                ui.set_tooltip(button, Some(&name));
                button
            }
            _ => cx
                .icons
                .button(ui, group, icon, ICON, cx.scale, &name, None),
        };
        Some(button)
    }

    /// A rejected key or an offer expires with time, not with an event.
    fn stale(&self, _cx: &Cx) -> bool {
        self.aids.shown() != self.shown
    }

    fn open(&mut self, cx: &mut Cx) -> Option<Ui> {
        let said = self
            .client
            .as_ref()
            .and_then(|client| client.accessibility());
        let compositor = self.shown_once(said);
        let state = State {
            reader: self.reader_key.as_ref(),
            compositor,
            offer: self.aids.offer(),
            failed: self.failed.clone(),
        };
        let (mut ui, widgets) = menu(cx, &state);
        let unread = std::mem::take(&mut self.unread);
        if let Some(message) = self.failed.as_ref().filter(|_| unread) {
            ui.announce(message, athanor_sal::Priority::Polite);
        }
        self.open = Some(widgets);
        Some(ui)
    }

    /// Acts on the menu's widget, as the GTK menu's rows do.
    fn event(&mut self, cx: &mut Cx, ui: &mut Ui, event: Event) -> Reply {
        let (Event::Toggled(widget) | Event::Selected(widget) | Event::Clicked(widget)) = event
        else {
            return Reply::Stay;
        };
        let Some(widgets) = &self.open else {
            return Reply::Stay;
        };
        // The person moved on: the last failure is not what the menu says now.
        let mut done = Reply::Stay;
        if self.failed.take().is_some() {
            if !cx.top {
                // The menu stands on the bar: without the line above it, it is placed again.
                done = Reply::Reopen;
            } else if let Some(line) = widgets.failed {
                ui.set_visible(line, false);
            }
        }
        let on = ui.is_active(widget);
        let asked = widgets.state(ui);
        if widget == widgets.high_contrast {
            if let Err(err) = appearance::apply(|choice| choice.high_contrast = on, theme::write) {
                tracing::error!(error = %err, "cannot switch high contrast");
                return match self.contrast_failed(on, Appearance::read().high_contrast) {
                    Reply::Stay => done,
                    reply => reply,
                };
            }
        } else if Some(widget) == widgets.reader {
            if let Some(key) = &self.reader_key {
                if let Err(err) = key.set_boolean(screen_reader::KEY, on) {
                    tracing::error!(error = %err, "cannot switch the screen reader");
                    return self.not_changed(&tr("Screen reader"));
                }
            }
        } else if Some(widget) == widgets.magnifier {
            let client = self.client.as_ref();
            let sent = magnifier::switch(self.magnifier_key.as_ref(), on, |enabled| {
                client
                    .map_or(Ok(()), |client| client.set_magnifier(enabled))
                    .map_err(|err| err.to_string())
            });
            if let Err(err) = sent {
                tracing::error!(error = ?err, "cannot switch the magnifier");
                return self.unmet(&tr("Magnifier"), &err, asked);
            }
        } else if Some(widget) == widgets.accept {
            if let Err(aid) = self.aids.accept() {
                return self.not_changed(&aids::aid_name(aid));
            }
            // The menu again, without the offer; the button follows once it closes.
            return Reply::Reopen;
        } else if Some(widget) == widgets.inverted
            || widgets.filters.iter().any(|(radio, _)| *radio == widget)
        {
            // Inversion and the filter are one compositor request and one write of the keys:
            // each sends the other's state.
            let client = self.client.as_ref();
            let sent = match widgets.screen_filter(ui) {
                Some((inverted, filter)) => a11y_filter::switch(
                    self.filter_keys.as_ref(),
                    inverted,
                    filter,
                    |on, filter| {
                        client
                            .map_or(Ok(()), |client| client.set_screen_filter(on, filter))
                            .map_err(|err| err.to_string())
                    },
                ),
                None => Err(Unmet::Refused("the filter in use has no name here".into())),
            };
            if let Err(err) = sent {
                tracing::error!(error = ?err, "cannot change the screen filter");
                let control = if Some(widget) == widgets.inverted {
                    tr("Invert colours")
                } else {
                    tr("Colour filter")
                };
                return self.unmet(&control, &err, asked);
            }
        }
        if done == Reply::Reopen {
            // The compositor has not said yet that it changed.
            self.asked = asked;
        }
        done
    }

    fn refresh(&mut self, _cx: &mut Cx, ui: &mut Ui) -> Reply {
        let Some(widgets) = &self.open else {
            return Reply::Stay;
        };
        if let (Some(reader), Some(key)) = (widgets.reader, &self.reader_key) {
            ui.set_active(reader, key.boolean(screen_reader::KEY));
        }
        let client = self.client.as_ref();
        match client.and_then(|client| client.accessibility()) {
            Some(state) => widgets.show(ui, state),
            None => Reply::Stay,
        }
    }

    fn closed(&mut self) {
        self.open = None;
        self.failed = None;
        self.asked = None;
    }

    fn heard(&mut self, event: &Compositor) -> Option<String> {
        self.aids.heard(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use athanor_apps::sal::Icons;
    use athanor_sal::Theme;
    use athanor_sulphur_client::KeyboardAid;
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::sync::OnceLock;

    #[test]
    fn the_menu_shows_the_compositors_rows_only_with_its_state() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        let empty = State {
            reader: None,
            compositor: None,
            offer: None,
            failed: None,
        };
        let (_, widgets) = menu(&cx, &empty);
        assert!(widgets.magnifier.is_none() && widgets.filters.is_empty());
        assert!(widgets.reader.is_none() && widgets.accept.is_none());
        let state = Accessibility {
            inverted: true,
            filter: ScreenFilter::Tritanopia,
            ..Accessibility::default()
        };
        let full = State {
            reader: None,
            compositor: Some(state),
            offer: Some(KeyboardAid::Sticky),
            failed: None,
        };
        let (ui, widgets) = menu(&cx, &full);
        assert_eq!(widgets.filters.len(), FILTERS.len());
        assert!(widgets.accept.is_some());
        assert_eq!(
            widgets.screen_filter(&ui),
            Some((true, ScreenFilter::Tritanopia))
        );
    }

    /// Whether a label under `id` says `text`.
    fn says(ui: &Ui, id: WidgetId, text: &str) -> bool {
        matches!(&ui.widget(id).kind, Kind::Label(label) if label == text)
            || ui.widget(id).children.iter().any(|&c| says(ui, c, text))
    }

    /// The menu keeps the focus when it is drawn again.
    #[test]
    fn the_menu_drawn_again_keeps_the_focus() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        let state = State {
            reader: None,
            compositor: Some(Accessibility::default()),
            offer: None,
            failed: None,
        };
        let (mut before, old) = menu(&cx, &state);
        before.set_focus(old.inverted);
        let (mut after, new) = menu(&cx, &state);
        after.carry(&before);
        assert_eq!(after.focus(), new.inverted);
    }

    /// The line of a failure moves no switch under the pointer: a menu hangs from a bar at the
    /// top and grows down, and stands on a bar at the bottom and grows up.
    #[test]
    fn the_line_of_a_failure_moves_no_switch() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let mut cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        for top in [true, false] {
            cx.top = top;
            // How far each control is from the side of the menu that stays in place.
            let places = |failed: Option<&str>| {
                let state = State {
                    reader: None,
                    compositor: Some(Accessibility::default()),
                    offer: Some(KeyboardAid::Sticky),
                    failed: failed.map(str::to_owned),
                };
                let (mut ui, widgets) = menu(&cx, &state);
                let (_, height) = ui.layout();
                let mut controls = vec![widgets.high_contrast];
                controls.extend(
                    [widgets.magnifier, widgets.inverted, widgets.accept]
                        .iter()
                        .flatten(),
                );
                controls.extend(widgets.filters.iter().map(|(radio, _)| *radio));
                let at = controls.into_iter().map(|id| ui.widget(id).rect.y);
                at.map(|y| if top { y } else { height - y })
                    .collect::<Vec<f32>>()
            };
            assert_eq!(
                places(Some("It could not be changed.")),
                places(None),
                "with the bar at the top: {top}"
            );
        }
    }

    /// The line above the switches is taken away with the menu drawn again, which keeps them in
    /// place on the bar; below them it is hidden where it is.
    #[test]
    fn the_line_of_a_failure_goes_without_moving_a_switch() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let mut cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        for (top, reply) in [(true, Reply::Stay), (false, Reply::Reopen)] {
            cx.top = top;
            let mut module = access();
            module.not_changed("Magnifier");
            let mut ui = module.open(&mut cx).expect("a menu");
            let event = Event::Clicked(Ui::ROOT);
            assert_eq!(module.event(&mut cx, &mut ui, event), reply, "top: {top}");
            let mut ui = module.open(&mut cx).expect("a menu");
            let event = Event::Clicked(Ui::ROOT);
            assert_eq!(
                module.event(&mut cx, &mut ui, event),
                Reply::Stay,
                "no line"
            );
        }
    }

    /// A menu drawn again by the press itself, before the compositor says that it changed, shows
    /// what the person asked for: with the bar at the bottom, where the line of the failure
    /// before goes, and when the change is applied and not saved.
    #[test]
    fn the_switches_stay_as_pressed_in_the_menu_drawn_again() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let mut cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        let state = State {
            reader: None,
            compositor: Some(Accessibility::default()),
            offer: None,
            failed: None,
        };
        for (top, keys) in [(false, None), (true, Some(unwritable_filter_keys()))] {
            cx.top = top;
            let (mut ui, widgets) = menu(&cx, &state);
            let inverted = widgets.inverted.expect("the switch");
            let mut module = access();
            module.not_changed("Magnifier");
            module.filter_keys = keys;
            module.open = Some(widgets);
            ui.set_active(inverted, true);
            let event = Event::Toggled(inverted);
            assert_eq!(module.event(&mut cx, &mut ui, event), Reply::Reopen);
            let ui = module.open(&mut cx).expect("a menu");
            let widgets = module.open.as_ref().expect("its widgets");
            let on = widgets.inverted.map(|widget| ui.is_active(widget));
            assert_eq!(on, Some(true), "with the bar at the top: {top}");
        }
    }

    /// What the person asked for goes before the compositor's old state, once; a refused change
    /// and a menu closed keep nothing.
    #[test]
    fn the_state_asked_for_is_shown_once_and_never_after_a_refusal() {
        let asked = Accessibility {
            magnifier: true,
            ..Accessibility::default()
        };
        let old = Some(Accessibility::default());
        let mut module = access();
        module.asked = Some(asked);
        assert_eq!(module.shown_once(old), Some(asked));
        assert_eq!(module.shown_once(old), old);
        module.unmet("Magnifier", &Unmet::Refused(String::new()), Some(asked));
        assert_eq!(module.shown_once(old), old, "refused");
        module.asked = Some(asked);
        module.closed();
        assert_eq!(module.shown_once(old), old, "closed");
    }

    /// A filter that this crate cannot name leaves every choice empty: the switches beside it
    /// still say what they show.
    #[test]
    fn the_switches_are_read_under_a_filter_without_a_name() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        let shown = Accessibility {
            magnifier: true,
            filter: ScreenFilter::Unknown,
            ..Accessibility::default()
        };
        let state = State {
            reader: None,
            compositor: Some(shown),
            offer: None,
            failed: None,
        };
        let (mut ui, widgets) = menu(&cx, &state);
        assert_eq!(widgets.state(&ui), Some(shown));
        assert_eq!(widgets.show(&mut ui, shown), Reply::Stay);

        // It came while the menu was open: no choice can be taken back, so it is drawn again.
        let known = Accessibility {
            filter: ScreenFilter::Greyscale,
            ..shown
        };
        assert_eq!(widgets.show(&mut ui, known), Reply::Stay);
        assert_eq!(widgets.show(&mut ui, shown), Reply::Reopen);
    }

    /// Under such a filter the inversion has nothing to go with to the compositor: it is said,
    /// and the switch does not stay as pressed.
    #[test]
    fn invert_colours_under_a_filter_without_a_name_says_it_did_not_change() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let mut cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: false,
            scale: 1,
            connector: None,
        };
        let state = State {
            reader: None,
            compositor: Some(Accessibility {
                filter: ScreenFilter::Unknown,
                ..Accessibility::default()
            }),
            offer: None,
            failed: None,
        };
        let (mut ui, widgets) = menu(&cx, &state);
        let inverted = widgets.inverted.expect("the switch");
        let mut module = access();
        module.not_changed("Magnifier");
        module.open = Some(widgets);
        ui.set_active(inverted, true);
        let event = Event::Toggled(inverted);
        assert_eq!(module.event(&mut cx, &mut ui, event), Reply::Reopen);
        assert_eq!(module.asked, None);
        let said = module.failed.as_deref();
        assert_eq!(said, Some("“Invert colours” could not be changed."));
    }

    /// A change the menu could not make is said on a line, which a screen reader reads.
    #[test]
    fn the_menu_says_the_change_it_could_not_make() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        let failed = "“Magnifier” could not be changed.";
        let state = State {
            reader: None,
            compositor: None,
            offer: None,
            failed: Some(failed.to_owned()),
        };
        let (after, _) = menu(&cx, &state);
        assert!(says(&after, Ui::ROOT, failed), "the line");
    }

    /// A menu drawn again for another reason does not read the failure again, and the next thing
    /// the person does takes its line away.
    #[test]
    fn a_failure_is_read_once_and_gone_at_the_next_action() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let mut cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        let mut module = access();
        module.not_changed("Magnifier");
        let first = module.open(&mut cx).expect("a menu");
        assert!(first.announcement().is_some(), "read as it appears");
        let mut again = module.open(&mut cx).expect("a menu");
        assert_eq!(again.announcement(), None, "read once");
        module.event(&mut cx, &mut again, Event::Clicked(Ui::ROOT));
        assert_eq!(module.failed, None);
    }

    /// An offer taken whose key could not be written says so, on the line of the other switches.
    #[test]
    fn an_aid_that_could_not_be_turned_on_is_said() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let mut cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        let mut module = access();
        module.heard(&Compositor::AidGesture(KeyboardAid::Sticky));
        let mut ui = module.open(&mut cx).expect("a menu");
        let accept = module.open.as_ref().and_then(|widgets| widgets.accept);
        let event = Event::Clicked(accept.expect("the offer"));
        assert_eq!(module.event(&mut cx, &mut ui, event), Reply::Reopen);
        let after = module.open(&mut cx).expect("a menu");
        let failed = "“sticky keys” could not be changed.";
        assert!(says(&after, Ui::ROOT, failed), "the line");
        assert!(after.announcement().is_some(), "read");
    }

    /// The screen reader turned on elsewhere, by its shortcut or in Settings, with the menu open
    /// and no compositor's state.
    #[test]
    fn the_open_menu_follows_the_screen_readers_key() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let mut cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        let dir = compiled(
            "a11y-reader",
            r#"<schemalist>
  <schema id="org.gnome.desktop.a11y.applications" path="/org/gnome/desktop/a11y/applications/">
    <key name="screen-reader-enabled" type="b"><default>false</default></key>
  </schema>
</schemalist>"#,
        );
        let source = gio::SettingsSchemaSource::from_directory(&dir, None, false).expect("source");
        std::fs::remove_dir_all(&dir).expect("the schema directory removed");
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let backend = gio::memory_settings_backend_new();
                let key = || screen_reader::settings(Some(&source), Some(&backend)).expect("key");
                let mut module = access();
                let woken = Rc::new(Cell::new(false));
                let seen = woken.clone();
                let wake: Wake = Rc::new(move |_| seen.set(true));
                let followed = key();
                follow_reader(&followed, &wake);
                module.reader_key = Some(followed);
                let mut ui = module.open(&mut cx).expect("a menu");
                let reader = module.open.as_ref().and_then(|widgets| widgets.reader);
                let reader = reader.expect("the switch");
                assert!(!ui.is_active(reader));

                key()
                    .set_boolean(screen_reader::KEY, true)
                    .expect("written");
                while context.iteration(false) {}
                assert!(woken.get(), "the bar is told");
                assert_eq!(module.refresh(&mut cx, &mut ui), Reply::Stay);
                assert!(ui.is_active(reader));
            })
            .expect("the context");
    }

    /// The module with no compositor and no key.
    fn access() -> AccessModule {
        AccessModule {
            client: None,
            aids: aids::Service::default(),
            shown: String::new(),
            reader_key: None,
            magnifier_key: None,
            filter_keys: None,
            night_light: None,
            open: None,
            failed: None,
            unread: false,
            asked: None,
        }
    }

    /// The schema `xml`, compiled in a directory named by `name`.
    fn compiled(name: &str, xml: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("athanor-bar-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("the schema directory");
        std::fs::write(dir.join("test.gschema.xml"), xml).expect("the schema");
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(&dir)
            .status()
            .expect("glib-compile-schemas");
        assert!(status.success(), "glib-compile-schemas: {status}");
        dir
    }

    /// The shipped filter keys on a backend that takes no write. The schema is compiled once: the
    /// tests run side by side.
    fn unwritable_filter_keys() -> gio::Settings {
        static DIR: OnceLock<PathBuf> = OnceLock::new();
        let dir = DIR.get_or_init(|| {
            let xml = include_str!(
                "../../../../../athanor-system-config/SOURCES/usr/share/glib-2.0/schemas/org.athanor.desktop.a11y.gschema.xml"
            );
            compiled("a11y-row", xml)
        });
        let source = gio::SettingsSchemaSource::from_directory(dir, None, false).expect("source");
        let backend = gio::null_settings_backend_new();
        a11y_filter::settings(Some(&source), Some(&backend)).expect("the keys")
    }

    #[test]
    fn a_failure_of_invert_colours_names_it() {
        let mut icons = Icons::new("Adwaita", Theme::default().text);
        let theme = Theme::default();
        let mut cx = Cx {
            icons: &mut icons,
            theme: &theme,
            secondary: theme.text,
            rtl: false,
            top: true,
            scale: 1,
            connector: None,
        };
        let state = State {
            reader: None,
            compositor: Some(Accessibility::default()),
            offer: None,
            failed: None,
        };
        let (mut ui, widgets) = menu(&cx, &state);
        let inverted = widgets.inverted.expect("the switch");
        let mut module = access();
        module.filter_keys = Some(unwritable_filter_keys());
        module.open = Some(widgets);
        ui.set_active(inverted, true);
        module.event(&mut cx, &mut ui, Event::Toggled(inverted));
        assert_eq!(
            module.failed.as_deref(),
            Some("“Invert colours” changed, but the setting was not saved.")
        );
    }

    #[test]
    fn high_contrast_that_did_change_is_not_said_to_have_failed() {
        let mut module = access();
        assert!(matches!(module.contrast_failed(true, true), Reply::Stay));
        assert_eq!(module.failed, None);
        assert!(matches!(module.contrast_failed(true, false), Reply::Reopen));
        assert_eq!(
            module.failed.as_deref(),
            Some("“High contrast” could not be changed.")
        );
    }

    #[test]
    fn a_change_applied_and_not_saved_says_so() {
        let mut module = access();
        module.unmet("Magnifier", &Unmet::NotSaved("read only".into()), None);
        assert_eq!(
            module.failed.as_deref(),
            Some("“Magnifier” changed, but the setting was not saved.")
        );
    }
}
