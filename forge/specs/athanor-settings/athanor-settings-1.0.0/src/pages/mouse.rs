//! Mouse and Touchpad (doc_settings.md SE16): `[mouse]` and `[touchpad]` of the preference
//! store's `input.toml`, read and written through `athanor_sulphur_client::input` alone, which
//! checks every key and value against Sulphur's list; Sulphur follows the file live. A key the
//! file leaves out shows the value the compositor applies for it (`input::MOUSE_DEFAULTS`,
//! `input::TOUCHPAD_DEFAULTS`). The tablet and touchscreen rows are absent (maintainer
//! decision, 2026-12-09): no interface names the input devices or the outputs yet (#1956).

use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_sulphur_client::input::{self, Input, Section, Setting, Stored};
use athanor_sulphur_client::store::Store;

use super::{Bind, Bound, Ctx, Page, RowSpec};
use crate::i18n::tr;
use crate::row;

const PAGE: &str = "mouse";
/// The step of the speed sliders, over libinput's -1 to 1.
pub const SPEED_STEP: f64 = 0.1;
/// The scroll speeds offered, as `scroll_factor`.
pub const SCROLL_FACTORS: [f64; 5] = [0.5, 1.0, 1.5, 2.0, 3.0];
const PROFILES: &[&str] = &["adaptive", "flat"];
const STATES: &[&str] = &["enabled", "disabled", "disabled_on_external_mouse"];
const TAP_MAPS: &[&str] = &["left_right_middle", "left_middle_right"];
const CLICK_METHODS: &[&str] = &["clickfinger", "button_areas"];
const SCROLL_METHODS: &[&str] = &["two_finger", "edge", "on_button_down", "no_scroll"];

/// What a control of the page writes: the section and the key.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    Switch(Section<'static>, &'static str),
    /// A drop-down over these values of the key.
    Choice(Section<'static>, &'static str, &'static [&'static str]),
    /// `left_handed`, as the primary button: left or right.
    Primary,
    Speed(Section<'static>),
    ScrollFactor,
}

impl Control {
    fn key(self) -> (Section<'static>, &'static str) {
        match self {
            Control::Switch(section, key) | Control::Choice(section, key, _) => (section, key),
            Control::Primary => (Section::Mouse, "left_handed"),
            Control::Speed(section) => (section, "speed"),
            Control::ScrollFactor => (Section::Mouse, "scroll_factor"),
        }
    }
}

/// A drop-down row over the values of a key, with the words shown for them.
struct ChoiceRow<'a> {
    section: Section<'static>,
    key: &'static str,
    values: &'static [&'static str],
    title: &'a str,
    labels: &'a [String],
}

impl Bind for Control {
    /// A refusal is shown on the row of the key whose write it refused.
    type Slot = (Section<'static>, &'static str);

    fn slot(self) -> Option<Self::Slot> {
        Some(self.key())
    }
}

/// The Mouse and Touchpad page, on the user's preference store.
pub fn new() -> Box<dyn Page> {
    Box::new(Mouse {
        store: Store::from_env(),
        bound: Bound::default(),
    })
}

/// The page of SE16.
pub struct Mouse {
    store: Result<Store, athanor_sulphur_client::store::Error>,
    /// The controls drawn, what each writes, and the last write refused, shown on its row until
    /// a write of that row succeeds.
    bound: Bound<Control>,
}

impl Mouse {
    /// The switch row of `row`, a [`Control::Switch`], on as its key is stored.
    fn switch(&mut self, ui: &mut Ui, parent: WidgetId, stored: &Stored, row: RowSpec<Control>) {
        let (_, key) = row.control.key();
        let on = stored
            .value(key)
            .and_then(Setting::as_bool)
            .unwrap_or_default();
        self.bound.switch(ui, parent, row, on);
    }

    /// The drop-down row of `choice`, its value chosen as its key is stored.
    fn choice(
        &mut self,
        ctx: &Ctx,
        ui: &mut Ui,
        parent: WidgetId,
        stored: &Stored,
        choice: ChoiceRow,
    ) {
        let ChoiceRow {
            section,
            key,
            values,
            title,
            labels,
        } = choice;
        let value = stored.value(key).and_then(Setting::as_choice);
        let at = values
            .iter()
            .position(|each| Some(*each) == value)
            .unwrap_or_default();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let row = RowSpec {
            control: Control::Choice(section, key, values),
            title,
            note: String::new(),
        };
        self.bound.drop_down(ui, parent, ctx.look, row, &labels, at);
    }

    fn speed(
        &mut self,
        ctx: &Ctx,
        ui: &mut Ui,
        parent: WidgetId,
        stored: &Stored,
        section: Section<'static>,
    ) {
        let value = stored
            .value("speed")
            .and_then(Setting::as_number)
            .unwrap_or_default()
            .clamp(-1.0, 1.0);
        let note = self.bound.note(Control::Speed(section), String::new());
        let added = row::slider(
            ui,
            parent,
            ctx.look,
            &tr("Speed"),
            Some(&note),
            -1.0,
            1.0,
            SPEED_STEP,
            value,
        );
        if let Some(id) = added {
            self.bound.push(id, Control::Speed(section));
        }
    }

    /// A group of the page under its heading.
    fn group(ctx: &Ctx, ui: &mut Ui, parent: WidgetId, name: &str) -> WidgetId {
        let group = ui.add(parent, Kind::Group(name.to_owned()));
        row::heading(ui, group, ctx.look, name);
        group
    }

    fn mouse(&mut self, ctx: &Ctx, ui: &mut Ui, body: WidgetId, stored: &Stored) {
        let group = Self::group(ctx, ui, body, &tr("Mouse"));
        let mouse = Section::Mouse;
        self.speed(ctx, ui, group, stored, mouse);
        let choice = ChoiceRow {
            section: mouse,
            key: "acceleration_profile",
            values: PROFILES,
            title: &tr("Acceleration"),
            labels: &[tr("Adaptive"), tr("Flat")],
        };
        self.choice(ctx, ui, group, stored, choice);
        let left_handed = stored
            .value("left_handed")
            .and_then(Setting::as_bool)
            .unwrap_or_default();
        let items = [tr("Left"), tr("Right")];
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        let row = RowSpec {
            control: Control::Primary,
            title: &tr("Primary button"),
            note: String::new(),
        };
        self.bound
            .drop_down(ui, group, ctx.look, row, &items, usize::from(left_handed));
        let row = RowSpec {
            control: Control::Switch(mouse, "natural_scroll"),
            title: &tr("Natural scrolling"),
            note: tr("Content moves the way the wheel turns"),
        };
        self.switch(ui, group, stored, row);
        let factor = stored
            .value("scroll_factor")
            .and_then(Setting::as_number)
            .unwrap_or(1.0);
        let items = [
            tr("Slow"),
            tr("Default"),
            tr("Fast"),
            tr("Faster"),
            tr("Fastest"),
        ];
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        let row = RowSpec {
            control: Control::ScrollFactor,
            title: &tr("Scroll speed"),
            note: String::new(),
        };
        self.bound
            .drop_down(ui, group, ctx.look, row, &items, nearest(factor));
        let row = RowSpec {
            control: Control::Switch(mouse, "middle_button_emulation"),
            title: &tr("Middle click"),
            note: tr("Press the left and right buttons together for a middle click"),
        };
        self.switch(ui, group, stored, row);
    }

    fn touchpad(&mut self, ctx: &Ctx, ui: &mut Ui, body: WidgetId, stored: &Stored) {
        let group = Self::group(ctx, ui, body, &tr("Touchpad"));
        let pad = Section::Touchpad;
        let choice = ChoiceRow {
            section: pad,
            key: "state",
            values: STATES,
            title: &tr("Touchpad"),
            labels: &[tr("On"), tr("Off"), tr("Off while a mouse is connected")],
        };
        self.choice(ctx, ui, group, stored, choice);
        self.speed(ctx, ui, group, stored, pad);
        let row = RowSpec {
            control: Control::Switch(pad, "tap_to_click"),
            title: &tr("Tap to click"),
            note: tr("Tap the touchpad to click"),
        };
        self.switch(ui, group, stored, row);
        let row = RowSpec {
            control: Control::Switch(pad, "tap_drag"),
            title: &tr("Tap and drag"),
            note: tr("Tap, then slide to drag"),
        };
        self.switch(ui, group, stored, row);
        let row = RowSpec {
            control: Control::Switch(pad, "tap_drag_lock"),
            title: &tr("Drag lock"),
            note: tr("A drag goes on after the finger lifts, until the next tap"),
        };
        self.switch(ui, group, stored, row);
        let choice = ChoiceRow {
            section: pad,
            key: "tap_button_map",
            values: TAP_MAPS,
            title: &tr("Tapping with more fingers"),
            labels: &[
                tr("Two fingers right-click, three middle-click"),
                tr("Two fingers middle-click, three right-click"),
            ],
        };
        self.choice(ctx, ui, group, stored, choice);
        let choice = ChoiceRow {
            section: pad,
            key: "click_method",
            values: CLICK_METHODS,
            title: &tr("Click method"),
            labels: &[tr("By number of fingers"), tr("By area of the touchpad")],
        };
        self.choice(ctx, ui, group, stored, choice);
        let row = RowSpec {
            control: Control::Switch(pad, "natural_scroll"),
            title: &tr("Natural scrolling"),
            note: tr("Content moves the way the fingers move"),
        };
        self.switch(ui, group, stored, row);
        let choice = ChoiceRow {
            section: pad,
            key: "scroll_method",
            values: SCROLL_METHODS,
            title: &tr("Scroll method"),
            labels: &[
                tr("Two fingers"),
                tr("Edge"),
                tr("While a button is held"),
                tr("No scrolling"),
            ],
        };
        self.choice(ctx, ui, group, stored, choice);
        let row = RowSpec {
            control: Control::Switch(pad, "disable_while_typing"),
            title: &tr("Disable while typing"),
            note: tr("Ignore the touchpad while keys are pressed"),
        };
        self.switch(ui, group, stored, row);
    }

    /// The value `id`'s control now holds, as its key takes it.
    fn value(ui: &Ui, id: WidgetId, control: Control) -> Option<Setting> {
        match control {
            Control::Switch(..) => Some(Setting::Boolean(ui.is_active(id))),
            Control::Choice(_, _, values) => ui
                .chosen(id)
                .and_then(|at| values.get(at))
                .copied()
                .map(Setting::Choice),
            Control::Primary => ui.chosen(id).map(|at| Setting::Boolean(at == 1)),
            Control::Speed(_) => ui.value(id).map(|value| Setting::Number(speed(value))),
            Control::ScrollFactor => ui
                .chosen(id)
                .and_then(|at| SCROLL_FACTORS.get(at))
                .map(|factor| Setting::Number(*factor)),
        }
    }
}

impl Page for Mouse {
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
            .map_or_else(|| tr("Mouse and Touchpad"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let read = match &self.store {
            Ok(store) => input::read(store).map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        let input = match read {
            Ok(input) => input,
            Err(error) => {
                tracing::error!(%error, "the input settings are not shown");
                let text = tr("The input settings cannot be read: {}").replacen("{}", &error, 1);
                let label = ui.add(column, Kind::Label(text));
                ctx.look.note(ui, label);
                return;
            }
        };
        for skipped in input.mouse.skipped.iter().chain(&input.touchpad.skipped) {
            tracing::warn!(%skipped, "input.toml: a key is shown at its default");
        }
        let view = ui.scroll(column, ctx.look.view_height());
        let body = row::column(ui, view);
        let Input { mouse, touchpad } = input;
        self.mouse(ctx, ui, body, &mouse);
        self.touchpad(ctx, ui, body, &touchpad);
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        let (Event::Toggled(id) | Event::Changed(id)) = *event else {
            return;
        };
        let Some(control) = self.bound.find(id) else {
            return;
        };
        let Some(value) = Self::value(ui, id, control) else {
            return;
        };
        let (section, key) = control.key();
        let written = match &self.store {
            Ok(store) => input::set(store, section, key, Some(value.to_toml()))
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        match written {
            Ok(()) => {
                if self.bound.saved_at(control) {
                    ctx.dirty.notify();
                }
            }
            Err(error) => {
                tracing::error!(%error, key, "cannot write an input setting");
                self.bound.refuse(control, error);
                // Drawn again from the store, so the control shows what holds, with the error.
                ctx.dirty.notify();
            }
        }
    }
}

/// The index of the scroll speed nearest `factor`.
fn nearest(factor: f64) -> usize {
    SCROLL_FACTORS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (**a - factor).abs().total_cmp(&(**b - factor).abs()))
        .map_or(1, |(at, _)| at)
}

/// A slider's value as a speed: whole steps, held to -1 to 1.
fn speed(value: f64) -> f64 {
    if value.is_nan() {
        return 0.0;
    }
    ((value / SPEED_STEP).round() * SPEED_STEP).clamp(-1.0, 1.0)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The page on a preference store of its own.
    pub(crate) fn page(name: &str) -> Mouse {
        let dir = std::env::temp_dir().join(format!("athanor-{name}-{}", std::process::id()));
        Mouse {
            store: Ok(Store::at(dir)),
            bound: Bound::default(),
        }
    }

    #[test]
    fn a_scroll_speed_between_the_choices_shows_the_nearest() {
        assert_eq!(nearest(1.0), 1);
        assert_eq!(nearest(0.1), 0);
        assert_eq!(nearest(1.7), 2, "1.5 is nearer than 2.0");
        assert_eq!(nearest(2.4), 3);
        assert_eq!(nearest(10.0), 4);
    }

    #[test]
    fn a_speed_is_held_to_whole_steps_within_libinputs_range() {
        assert_eq!(speed(0.04), 0.0);
        assert!((speed(0.26) - 0.3).abs() < 1e-9);
        assert_eq!(speed(-3.0), -1.0);
        assert_eq!(speed(f64::NAN), 0.0);
    }

    #[test]
    fn every_choice_is_a_value_its_key_accepts() {
        let dir = std::env::temp_dir().join(format!("athanor-mouse-{}", std::process::id()));
        let store = Store::at(dir.clone());
        for (section, key, values) in [
            (Section::Mouse, "acceleration_profile", PROFILES),
            (Section::Touchpad, "state", STATES),
            (Section::Touchpad, "tap_button_map", TAP_MAPS),
            (Section::Touchpad, "click_method", CLICK_METHODS),
            (Section::Touchpad, "scroll_method", SCROLL_METHODS),
        ] {
            for value in values {
                input::set(&store, section, key, Some(Setting::Choice(value).to_toml()))
                    .expect(value);
            }
        }
        for factor in SCROLL_FACTORS {
            input::set(
                &store,
                Section::Mouse,
                "scroll_factor",
                Some(Setting::Number(factor).to_toml()),
            )
            .expect("a factor");
        }
        std::fs::remove_dir_all(dir).expect("cleanup");
    }
}
