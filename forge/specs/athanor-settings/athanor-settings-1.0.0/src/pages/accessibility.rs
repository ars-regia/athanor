//! Accessibility (doc_settings.md SE18): the preferences of doc_accessibility.md AX2, each
//! written to the key its consumers read, through the table of SE7 alone. Rows whose writer or
//! schema is not shipped yet are absent (maintainer decision, 2026-12-09): the magnifier's
//! behaviour and the colour filters, which wait for the preference store's magnifier step
//! (#1829), and mono audio (AX19), whose schema `org.athanor.desktop.audio` athanor-sessiond
//! ships while its row is not written yet.
//! High contrast goes through the apply function of doc_visual_language.md VL4, as the bar's
//! row does, so that the compositor's outline follows it.

use std::convert::Infallible;

use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_settings_core::writes::{handle, Value, KEY_DELAY};
use athanor_style::appearance;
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

/// The text sizes every surface is whole at (AX9).
pub const TEXT_SCALES: [f64; 3] = [1.0, 1.25, 1.5];
/// The cursor sizes offered, in pixels.
pub const CURSOR_SIZES: [i32; 5] = [24, 32, 48, 64, 96];
/// The step of the delay sliders, in milliseconds.
const DELAY_STEP: f64 = 50.0;
/// The height of the page's viewport, in logical pixels: with the title it keeps the window at
/// its least height.
// shortcut: a fixed viewport, until Settings' window takes its height from the compositor
// (SL3); a taller window still scrolls the page in 440 px.
const VIEW_HEIGHT: f32 = 440.0;

/// A switch of the page and the key it writes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Switch {
    Menu,
    Reader,
    Magnifier,
    Contrast,
    Motion,
    Shapes,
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
            Switch::Contrast => (IFACE, "high-contrast", false),
            Switch::Motion => (INTERFACE, "enable-animations", true),
            Switch::Shapes => (IFACE, "show-status-shapes", false),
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
            Switch::Contrast => (tr("High contrast"), String::new()),
            Switch::Motion => (tr("Reduce motion"), tr("Nothing moves, blinks or slides")),
            Switch::Shapes => (
                tr("Status shapes"),
                tr("Show a state with a shape as well as a colour"),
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
}

impl Bind for Control {
    type Slot = Infallible;

    /// None: a refused write is logged, and the page drawn again shows what the store holds.
    fn slot(self) -> Option<Infallible> {
        None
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
        if switch == Switch::Contrast {
            return appearance::apply(|choice| choice.high_contrast = on, theme::write)
                .map_err(|error| error.to_string());
        }
        self.set(schema, key, on != inverted)?;
        // The reader needs every toolkit on the accessibility bus. Turning it off leaves the
        // bus on: the on-screen keyboard and other assistive technologies may still read it.
        if switch == Switch::Reader && on {
            self.set(INTERFACE, "toolkit-accessibility", true)?;
        }
        Ok(())
    }

    /// Adds the switch, when its key is installed.
    fn switch(&mut self, ui: &mut Ui, parent: WidgetId, switch: Switch) {
        let (schema, key, inverted) = switch.key();
        let Some(value) = self.get::<bool>(schema, key) else {
            return;
        };
        let (title, note) = switch.texts();
        let row = RowSpec {
            control: Control::Switch(switch),
            title: &title,
            note,
        };
        self.bound.switch(ui, parent, row, value != inverted);
    }

    /// Adds the slider of a delay, when its key is installed: the stored value held to AX11's
    /// bound.
    fn delay(&mut self, ctx: &Ctx, ui: &mut Ui, parent: WidgetId, key: &'static str, title: &str) {
        let Some(value) = self.get::<i32>(KEYBOARD, key) else {
            return;
        };
        let (min, max) = KEY_DELAY;
        let value = f64::from(value.clamp(min, max));
        let note = tr("In milliseconds");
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
    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Accessibility"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let view = ui.scroll(column, VIEW_HEIGHT);
        let body = row::column(ui, view);

        self.switch(ui, body, Switch::Menu);

        let seeing = Self::group(ctx, ui, body, &tr("Seeing"));
        self.switch(ui, seeing, Switch::Reader);
        self.switch(ui, seeing, Switch::Magnifier);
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
        };
        if let Err(error) = written {
            tracing::error!(%error, "cannot write an accessibility preference");
            // Drawn again from the store, so the control shows what holds.
            ctx.dirty.notify();
        }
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
mod tests {
    use super::*;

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
    fn every_switch_writes_a_key_of_the_table() {
        for switch in [
            Switch::Menu,
            Switch::Reader,
            Switch::Magnifier,
            Switch::Contrast,
            Switch::Motion,
            Switch::Shapes,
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
}
