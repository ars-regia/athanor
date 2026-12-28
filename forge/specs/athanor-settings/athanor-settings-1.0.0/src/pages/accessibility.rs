//! Accessibility (doc_settings.md SE18): the preferences of doc_accessibility.md AX2, each
//! written to the key its consumers read, through the table of SE7 alone, except the
//! magnifier's behaviour, which `accessibility.toml` of the preference store holds and its
//! writer writes (ADR-0150 P3). A row whose schema is not installed is absent (maintainer
//! decision, 2026-12-09). The magnifier's overlay has no row: the compositor draws none (AX10,
//! #2134). High contrast goes through the apply function of doc_visual_language.md VL4, as the
//! bar's row does, so that the compositor's outline follows it.

use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_settings_core::writes::{handle, Value, KEY_DELAY};
use athanor_style::appearance;
use athanor_sulphur_client::accessibility::{self as magnifier, Magnifier, Movement};
use athanor_sulphur_client::{keyboard, theme};
use glib::variant::{FromVariant, StaticVariantType, ToVariant};

use super::{Bind, Bound, Ctx, Page, RowSpec};
use crate::gsettings::Store;
use crate::i18n::tr;
use crate::row;

const PAGE: &str = "accessibility";
const A11Y: &str = "org.gnome.desktop.a11y";
const APPS: &str = "org.gnome.desktop.a11y.applications";
const IFACE: &str = "org.gnome.desktop.a11y.interface";
const KEYBOARD: &str = "org.gnome.desktop.a11y.keyboard";
const INTERFACE: &str = "org.gnome.desktop.interface";
const FILTER: &str = "org.athanor.desktop.a11y";
const AUDIO: &str = "org.athanor.desktop.audio";

/// The colour filters offered, by their nick in `org.athanor.desktop.a11y`.
pub const FILTERS: [&str; 5] = [
    "none",
    "greyscale",
    "protanopia",
    "deuteranopia",
    "tritanopia",
];
/// The step of the zoom step's slider, in percent, and its least value: the slider offers the
/// multiples of 5 within the writer's bound.
const INCREMENT_STEP: f64 = 5.0;

/// The text sizes every surface is whole at (AX9).
pub const TEXT_SCALES: [f64; 3] = [1.0, 1.25, 1.5];
/// The cursor sizes offered, in pixels.
pub const CURSOR_SIZES: [i32; 5] = [24, 32, 48, 64, 96];
/// The step of the delay sliders, in milliseconds.
const DELAY_STEP: f64 = 50.0;
/// A switch of the page and the key it writes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Switch {
    Menu,
    Reader,
    Magnifier,
    /// The magnifier's Super and scroll wheel, in `accessibility.toml`.
    MouseZoom,
    Invert,
    Contrast,
    Motion,
    Shapes,
    Mono,
    Keyboard,
    Sticky,
    Slow,
    Bounce,
}

impl Switch {
    /// The schema and key it writes, and whether the switch is on when the key is false.
    fn key(self) -> (&'static str, &'static str, bool) {
        match self {
            Switch::Menu => (A11Y, "always-show-universal-access-status", false),
            Switch::Reader => (APPS, "screen-reader-enabled", false),
            Switch::Magnifier => (APPS, "screen-magnifier-enabled", false),
            Switch::MouseZoom => (magnifier::FILE, "enable_mouse_zoom_shortcuts", false),
            Switch::Invert => (FILTER, "color-inversion", false),
            Switch::Contrast => (IFACE, "high-contrast", false),
            Switch::Motion => (INTERFACE, "enable-animations", true),
            Switch::Shapes => (IFACE, "show-status-shapes", false),
            Switch::Mono => (AUDIO, "mono", false),
            Switch::Keyboard => (APPS, "screen-keyboard-enabled", false),
            Switch::Sticky => (KEYBOARD, "stickykeys-enable", false),
            Switch::Slow => (KEYBOARD, "slowkeys-enable", false),
            Switch::Bounce => (KEYBOARD, "bouncekeys-enable", false),
        }
    }

    /// Its title and second line.
    fn texts(self) -> (String, String) {
        match self {
            Switch::Menu => (
                tr("Always show the accessibility menu"),
                tr("Keep the menu in the bar when no aid is on"),
            ),
            Switch::Reader => (tr("Screen reader"), tr("Read the screen aloud")),
            Switch::Magnifier => (
                tr("Magnifier"),
                tr("Zoom in and out with Super+= and Super+-"),
            ),
            Switch::MouseZoom => (
                tr("Zoom with the mouse"),
                tr("Super and the scroll wheel zoom in and out"),
            ),
            Switch::Invert => (tr("Invert colours"), String::new()),
            Switch::Contrast => (tr("High contrast"), String::new()),
            Switch::Motion => (tr("Reduce motion"), tr("Nothing moves, blinks or slides")),
            Switch::Shapes => (
                tr("Status shapes"),
                tr("Show a state with a shape as well as a colour"),
            ),
            Switch::Mono => (
                tr("Mono audio"),
                tr("Play the same sound on the left and on the right"),
            ),
            Switch::Keyboard => (
                tr("On-screen keyboard"),
                tr("Type with a keyboard on screen"),
            ),
            Switch::Sticky => (
                tr("Sticky keys"),
                tr("Press the keys of a shortcut one at a time"),
            ),
            Switch::Slow => (
                tr("Slow keys"),
                tr("A key types only once it has been held"),
            ),
            Switch::Bounce => (tr("Bounce keys"), tr("Ignore a key pressed again at once")),
        }
    }
}

/// What a control of the page writes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    Switch(Switch),
    TextSize,
    CursorSize,
    /// The slider of a delay, by its key in `org.gnome.desktop.a11y.keyboard`.
    Delay(&'static str),
    /// The magnifier's zoom step, in `accessibility.toml`.
    Increment,
    /// How the magnified view follows the pointer, in `accessibility.toml`.
    Moves,
    Filter,
}

impl Bind for Control {
    type Slot = Self;

    fn slot(self) -> Option<Self> {
        Some(self)
    }
}

/// The Accessibility page, with nothing drawn yet, on GSettings' default backend.
pub fn new() -> Box<dyn Page> {
    Box::new(Accessibility {
        store: Store::default(),
        bound: Bound::default(),
    })
}

/// The page of SE18: AX2's preferences, each read from and written to its key in SE7's table.
pub struct Accessibility {
    store: Store,
    /// The controls drawn, and what each writes.
    bound: Bound<Control>,
}

impl Accessibility {
    /// The value of `schema key`, when the table gives the page that key and it is installed.
    fn get<T: Value + FromVariant + StaticVariantType>(
        &self,
        schema: &str,
        key: &str,
    ) -> Option<T> {
        let handle = handle::<T>(PAGE, schema, key)?;
        self.store
            .read(&handle)
            .map_err(|error| tracing::warn!(%error, "an accessibility row is not shown"))
            .ok()
    }

    /// Writes `value` to `schema key` through the table.
    fn set<T: Value + ToVariant + StaticVariantType>(
        &self,
        schema: &str,
        key: &str,
        value: T,
    ) -> Result<(), String> {
        let handle = handle::<T>(PAGE, schema, key)
            .ok_or_else(|| format!("{schema} {key} is not the Accessibility page's to write"))?;
        self.store
            .write(&handle, value)
            .map_err(|error| error.to_string())
    }

    fn write_switch(&self, switch: Switch, on: bool) -> Result<(), String> {
        let (schema, key, inverted) = switch.key();
        if switch == Switch::MouseZoom {
            return write_magnifier(|magnifier| magnifier.mouse_shortcuts = on);
        }
        if switch == Switch::Contrast {
            return appearance::apply(|choice| choice.high_contrast = on, theme::write)
                .map_err(|error| error.to_string());
        }
        self.set(schema, key, on != inverted)?;
        // The reader needs every toolkit on the accessibility bus. Turning it off leaves the
        // bus on: the on-screen keyboard and other assistive technologies may still read it.
        if switch == Switch::Reader && on {
            if let Err(error) = self.set(INTERFACE, "toolkit-accessibility", true) {
                self.set(schema, key, false)?;
                return Err(error);
            }
        }
        Ok(())
    }

    /// Adds the switch, when its key is installed.
    fn switch(&mut self, ui: &mut Ui, parent: WidgetId, switch: Switch) {
        let (schema, key, inverted) = switch.key();
        let Some(value) = self.get::<bool>(schema, key) else {
            return;
        };
        self.switch_at(ui, parent, switch, value != inverted);
    }

    /// Adds the switch, on or off.
    fn switch_at(&mut self, ui: &mut Ui, parent: WidgetId, switch: Switch, on: bool) {
        let (title, note) = switch.texts();
        let row = RowSpec {
            control: Control::Switch(switch),
            title: &title,
            note,
        };
        self.bound.switch(ui, parent, row, on);
    }

    /// The magnifier's behaviour from `accessibility.toml`: its zoom step, how the view follows
    /// the pointer, and the mouse's zoom. A file that cannot be read shows no row.
    fn magnifier(&mut self, ctx: &Ctx, ui: &mut Ui, parent: WidgetId) {
        let stored = match magnifier::read() {
            Ok(stored) => stored,
            Err(error) => {
                tracing::warn!(%error, "the magnifier's rows are not shown");
                return;
            }
        };
        let max = *magnifier::INCREMENT.end();
        let note = tr("How much each step zooms in, in percent");
        let note = self.bound.note(Control::Increment, note);
        let added = row::slider(
            ui,
            parent,
            ctx.look,
            &tr("Zoom step"),
            Some(&note),
            INCREMENT_STEP,
            f64::from(max),
            INCREMENT_STEP,
            shown_increment(stored.increment),
        );
        if let Some(id) = added {
            self.bound.push(id, Control::Increment);
        }
        let items: Vec<String> = Movement::all().into_iter().map(movement_label).collect();
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        let at = Movement::all()
            .iter()
            .position(|each| *each == stored.movement)
            .unwrap_or(0);
        let row = RowSpec {
            control: Control::Moves,
            title: &tr("Magnified view"),
            note: String::new(),
        };
        self.bound.drop_down(ui, parent, ctx.look, row, &items, at);
        self.switch_at(ui, parent, Switch::MouseZoom, stored.mouse_shortcuts);
    }

    /// The colour filter's drop-down, when its key is installed.
    fn filter(&mut self, ctx: &Ctx, ui: &mut Ui, parent: WidgetId) {
        let Some(stored) = self.get::<String>(FILTER, "color-filter") else {
            return;
        };
        let items: Vec<String> = FILTERS.into_iter().map(filter_label).collect();
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        let at = FILTERS.iter().position(|nick| *nick == stored).unwrap_or(0);
        let row = RowSpec {
            control: Control::Filter,
            title: &tr("Colour filter"),
            note: String::new(),
        };
        self.bound.drop_down(ui, parent, ctx.look, row, &items, at);
    }

    /// Adds the slider of a delay, when its key is installed: the stored value held to AX11's
    /// bound.
    fn delay(&mut self, ctx: &Ctx, ui: &mut Ui, parent: WidgetId, key: &'static str, title: &str) {
        let Some(value) = self.get::<i32>(KEYBOARD, key) else {
            return;
        };
        let (min, max) = KEY_DELAY;
        let value = f64::from(value.clamp(min, max));
        let note = self.bound.note(Control::Delay(key), tr("In milliseconds"));
        let added = row::slider(
            ui,
            parent,
            ctx.look,
            title,
            Some(&note),
            f64::from(min),
            f64::from(max),
            DELAY_STEP,
            value,
        );
        if let Some(id) = added {
            self.bound.push(id, Control::Delay(key));
        }
    }

    /// A row that shows `value` and takes no input.
    fn shown(ctx: &Ctx, ui: &mut Ui, parent: WidgetId, title: &str, note: &str, value: &str) {
        let frame = row::row_frame(ui, parent, ctx.look, title, Some(note));
        ui.add(frame, Kind::Label(value.to_owned()));
    }

    /// A group of the page under its heading.
    fn group(ctx: &Ctx, ui: &mut Ui, parent: WidgetId, name: &str) -> WidgetId {
        let group = ui.add(parent, Kind::Group(name.to_owned()));
        row::heading(ui, group, ctx.look, name);
        group
    }
}

impl Page for Accessibility {
    fn leave(&mut self) {
        self.bound.saved();
    }

    fn refusal(&mut self) -> Option<String> {
        self.bound.refusal()
    }

    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Accessibility"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let view = ui.scroll(column, ctx.look.view_height());
        let body = row::column(ui, view);

        self.switch(ui, body, Switch::Menu);

        let seeing = Self::group(ctx, ui, body, &tr("Seeing"));
        self.switch(ui, seeing, Switch::Reader);
        self.switch(ui, seeing, Switch::Magnifier);
        self.magnifier(ctx, ui, seeing);
        self.switch(ui, seeing, Switch::Invert);
        self.filter(ctx, ui, seeing);
        self.switch(ui, seeing, Switch::Contrast);
        if let Some(scale) = self.get::<f64>(INTERFACE, "text-scaling-factor") {
            let items = [tr("Default"), tr("Large"), tr("Larger")];
            let items: Vec<&str> = items.iter().map(String::as_str).collect();
            let row = RowSpec {
                control: Control::TextSize,
                title: &tr("Text size"),
                note: String::new(),
            };
            let at = nearest(&TEXT_SCALES, |each| (each - scale).abs());
            self.bound.drop_down(ui, seeing, ctx.look, row, &items, at);
        }
        if let Some(size) = self.get::<i32>(INTERFACE, "cursor-size") {
            let items = [
                tr("Default"),
                tr("Medium"),
                tr("Large"),
                tr("Larger"),
                tr("Largest"),
            ];
            let items: Vec<&str> = items.iter().map(String::as_str).collect();
            // AX9: the compositor reads XCURSOR_SIZE at the start of the session.
            let row = RowSpec {
                control: Control::CursorSize,
                title: &tr("Cursor size"),
                note: tr("Applications follow at once; the pointer the desktop draws changes at the next login"),
            };
            let at = nearest(&CURSOR_SIZES, |each| f64::from(each.abs_diff(size)));
            self.bound.drop_down(ui, seeing, ctx.look, row, &items, at);
        }
        self.switch(ui, seeing, Switch::Motion);
        self.switch(ui, seeing, Switch::Shapes);

        // The group's one row: without its schema there is no heading either.
        let (audio, mono, _) = Switch::Mono.key();
        if let Some(on) = self.get::<bool>(audio, mono) {
            let hearing = Self::group(ctx, ui, body, &tr("Hearing"));
            self.switch_at(ui, hearing, Switch::Mono, on);
        }

        let typing = Self::group(ctx, ui, body, &tr("Typing"));
        self.switch(ui, typing, Switch::Keyboard);
        self.switch(ui, typing, Switch::Sticky);
        self.switch(ui, typing, Switch::Slow);
        self.delay(ctx, ui, typing, "slowkeys-delay", &tr("Slow keys delay"));
        self.switch(ui, typing, Switch::Bounce);
        self.delay(
            ctx,
            ui,
            typing,
            "bouncekeys-delay",
            &tr("Bounce keys delay"),
        );
        // Keyboard repeat is the Keyboard page's to write (LN9), read here from the same store.
        match keyboard::read() {
            Ok(xkb) => {
                let note = tr("Set on the Keyboard page");
                let delay = tr("{} ms").replacen("{}", &xkb.repeat_delay.to_string(), 1);
                Self::shown(ctx, ui, typing, &tr("Repeat delay"), &note, &delay);
                let rate = tr("{} per second").replacen("{}", &xkb.repeat_rate.to_string(), 1);
                Self::shown(ctx, ui, typing, &tr("Repeat rate"), &note, &rate);
            }
            Err(error) => tracing::warn!(%error, "keyboard repeat is not shown"),
        }
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        let (Event::Toggled(id) | Event::Changed(id)) = *event else {
            return;
        };
        let Some(control) = self.bound.find(id) else {
            return;
        };
        let written = match control {
            Control::Switch(switch) => self.write_switch(switch, ui.is_active(id)),
            Control::TextSize => match ui.chosen(id).and_then(|at| TEXT_SCALES.get(at)) {
                Some(&scale) => self.set(INTERFACE, "text-scaling-factor", scale),
                None => Ok(()),
            },
            Control::CursorSize => match ui.chosen(id).and_then(|at| CURSOR_SIZES.get(at)) {
                Some(&size) => self.set(INTERFACE, "cursor-size", size),
                None => Ok(()),
            },
            Control::Delay(key) => match ui.value(id) {
                Some(value) => self.set(KEYBOARD, key, delay_ms(value)),
                None => Ok(()),
            },
            Control::Increment => match ui.value(id) {
                Some(value) => write_magnifier(|magnifier| magnifier.increment = increment(value)),
                None => Ok(()),
            },
            Control::Moves => match ui
                .chosen(id)
                .and_then(|at| Movement::all().get(at).copied())
            {
                Some(movement) => write_magnifier(|magnifier| magnifier.movement = movement),
                None => Ok(()),
            },
            Control::Filter => match ui.chosen(id).and_then(|at| FILTERS.get(at)) {
                Some(nick) => self.set(FILTER, "color-filter", (*nick).to_owned()),
                None => Ok(()),
            },
        };
        match written {
            Ok(()) => {
                if !self.bound.saved() {
                    return;
                }
            }
            Err(error) => {
                tracing::error!(%error, "cannot write an accessibility preference");
                self.bound.refuse(control, error);
            }
        }
        // Drawn again from the store, so the control shows what holds.
        ctx.dirty.notify();
    }
}

/// Reads `accessibility.toml`, changes one of its values and writes it back through its writer.
fn write_magnifier(change: impl FnOnce(&mut Magnifier)) -> Result<(), String> {
    let mut stored = magnifier::read().map_err(|error| error.to_string())?;
    change(&mut stored);
    magnifier::write(&stored).map_err(|error| error.to_string())
}

/// The slider's value for a stored zoom step: 0, which athanor-sulphur replaces with the default
/// step (`magnifier_settings::State::load_zoom`), as that step, and any other held to the
/// slider's range. Showing writes nothing: the file keeps its value until the slider moves.
fn shown_increment(stored: u32) -> f64 {
    let effective = match stored {
        0 => Magnifier::default().increment,
        other => other,
    };
    f64::from(effective.min(*magnifier::INCREMENT.end())).max(INCREMENT_STEP)
}

/// A slider's value as a zoom step, whole percent held to the writer's bound.
fn increment(value: f64) -> u32 {
    let (min, max) = (*magnifier::INCREMENT.start(), *magnifier::INCREMENT.end());
    // `max` and `min` take the bound over a NaN, which `clamp` would keep and the cast make 0,
    // below the bound; in range after them, so the cast neither wraps nor saturates.
    value.round().max(f64::from(min)).min(f64::from(max)) as u32
}

fn movement_label(movement: Movement) -> String {
    match movement {
        Movement::OnEdge => tr("Moves when the pointer reaches its edge"),
        Movement::Centered => tr("Keeps the pointer in the middle"),
        Movement::Continuously => tr("Moves with the pointer"),
    }
}

fn filter_label(nick: &str) -> String {
    match nick {
        "greyscale" => tr("Greyscale"),
        "protanopia" => tr("Red-green (protanopia)"),
        "deuteranopia" => tr("Green-red (deuteranopia)"),
        "tritanopia" => tr("Blue-yellow (tritanopia)"),
        _ => tr("No colour filter"),
    }
}

/// The index of the value of `values` at the least `distance`.
fn nearest<T: Copy>(values: &[T], distance: impl Fn(T) -> f64) -> usize {
    values
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| distance(**a).total_cmp(&distance(**b)))
        .map_or(0, |(at, _)| at)
}

/// A slider's value as a delay, whole milliseconds held to AX11's bound.
fn delay_ms(value: f64) -> i32 {
    let (min, max) = KEY_DELAY;
    // In range after the clamp, so the cast neither wraps nor saturates.
    value.round().clamp(f64::from(min), f64::from(max)) as i32
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The page with every schema it reads installed, so that it draws all its rows.
    pub(crate) fn every_row(name: &str) -> (Accessibility, testing::Private) {
        let gnome = [
            "org.gnome.desktop.enums.xml",
            "org.gnome.desktop.a11y.gschema.xml",
            "org.gnome.desktop.a11y.applications.gschema.xml",
            "org.gnome.desktop.a11y.interface.gschema.xml",
            "org.gnome.desktop.a11y.magnifier.gschema.xml",
            "org.gnome.desktop.interface.gschema.xml",
        ]
        .map(|file| (file, gnome_schema(file)));
        let athanor = [
            (
                "org.athanor.desktop.a11y.gschema.xml",
                include_str!("../../../../athanor-system-config/SOURCES/usr/share/glib-2.0/schemas/org.athanor.desktop.a11y.gschema.xml"),
            ),
            (
                "org.athanor.desktop.audio.gschema.xml",
                include_str!("../../../../athanor-sessiond/athanor-sessiond-1.0.0/data/org.athanor.desktop.audio.gschema.xml"),
            ),
        ];
        let schemas: Vec<(&str, &str)> = gnome
            .iter()
            .map(|(file, text)| (*file, text.as_str()))
            .chain(athanor)
            .collect();
        let private = testing::private(name, &schemas, "/");
        let page = Accessibility {
            store: private.store(),
            bound: Bound::default(),
        };
        (page, private)
    }

    #[test]
    fn a_stored_value_between_the_choices_shows_the_nearest() {
        let scale = |value: f64| nearest(&TEXT_SCALES, |each| (each - value).abs());
        assert_eq!(scale(1.0), 0);
        assert_eq!(scale(1.1), 0);
        assert_eq!(scale(1.2), 1);
        assert_eq!(scale(2.0), 2);
        let cursor = |size: i32| nearest(&CURSOR_SIZES, |each| f64::from(each.abs_diff(size)));
        assert_eq!(cursor(24), 0);
        assert_eq!(cursor(40), 1, "the first of two at equal distance");
        assert_eq!(cursor(-5), 0);
        assert_eq!(cursor(200), 4);
    }

    #[test]
    fn a_delay_is_held_to_ax11s_bound() {
        assert_eq!(delay_ms(-50.0), 0);
        assert_eq!(delay_ms(300.4), 300);
        assert_eq!(delay_ms(5000.0), 2000);
        assert_eq!(delay_ms(f64::NAN), 0);
    }

    #[test]
    fn a_zoom_step_is_held_to_the_writers_bound() {
        assert_eq!(increment(-5.0), 1);
        assert_eq!(increment(52.4), 52);
        assert_eq!(increment(900.0), 400);
        assert_eq!(increment(f64::NAN), 1);
    }

    #[test]
    fn a_stored_zoom_step_is_shown_as_the_compositor_applies_it() {
        assert_eq!(
            shown_increment(0),
            50.0,
            "0 is the compositor's default step"
        );
        assert_eq!(
            shown_increment(3),
            INCREMENT_STEP,
            "under the slider's least value"
        );
        assert_eq!(shown_increment(75), 75.0);
        assert_eq!(shown_increment(900), 400.0, "the slider's greatest value");
    }

    #[test]
    fn every_switch_writes_a_key_of_the_table() {
        let (_, key, _) = Switch::MouseZoom.key();
        assert_eq!(
            key, "enable_mouse_zoom_shortcuts",
            "the store's, not the table's"
        );
        assert!(!Switch::MouseZoom.texts().0.is_empty());
        assert!(handle::<String>(PAGE, FILTER, "color-filter").is_some());
        for switch in [
            Switch::Menu,
            Switch::Reader,
            Switch::Magnifier,
            Switch::Invert,
            Switch::Contrast,
            Switch::Motion,
            Switch::Shapes,
            Switch::Mono,
            Switch::Keyboard,
            Switch::Sticky,
            Switch::Slow,
            Switch::Bounce,
        ] {
            let (schema, key, _) = switch.key();
            assert!(handle::<bool>(PAGE, schema, key).is_some(), "{switch:?}");
            assert!(!switch.texts().0.is_empty(), "{switch:?} is named");
        }
    }

    use crate::gsettings::testing::{self, gnome_schema, TempDir};
    use crate::pages::test_harness::Harness;

    /// The page on a private store whose keyfile writes beneath `root` alone.
    fn page(name: &str, root: &str) -> (Accessibility, TempDir) {
        let schemas = [
            "org.gnome.desktop.enums.xml",
            "org.gnome.desktop.a11y.applications.gschema.xml",
            "org.gnome.desktop.interface.gschema.xml",
        ]
        .map(|file| (file, gnome_schema(file)));
        let (store, _, dir) = testing::store(&format!("a11y-{name}"), &schemas, root);
        let page = Accessibility {
            store,
            bound: Bound::default(),
        };
        (page, dir)
    }

    fn says_not_saved(harness: &Harness) -> bool {
        let spoken = harness
            .ui
            .announcement()
            .is_some_and(|(text, _)| text.starts_with("Not saved: "));
        let shown = harness
            .labels()
            .iter()
            .any(|label| label.starts_with("Not saved: "));
        spoken && shown
    }

    /// M14f: a refused write is shown on the row and spoken, not only logged.
    #[test]
    fn a_refused_write_is_shown_and_spoken() {
        let (mut page, _dir) = page("refused", "/org/elsewhere/");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        harness.toggle(&mut page, "Screen reader", true);
        assert!(says_not_saved(&harness));
        page.leave();
        harness.draw(&mut page);
        assert!(page.bound.error(Control::Switch(Switch::Reader)).is_none());
    }

    /// The reader's second write failing leaves the reader as it was.
    #[test]
    fn a_reader_that_cannot_reach_the_bus_is_not_left_on() {
        let (mut page, _dir) = page("reader", "/org/gnome/desktop/a11y/");
        let mut harness = Harness::new();
        harness.draw(&mut page);
        harness.toggle(&mut page, "Screen reader", true);
        assert_eq!(page.get::<bool>(APPS, "screen-reader-enabled"), Some(false));
        assert!(says_not_saved(&harness));
    }
}
