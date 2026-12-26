//! Appearance (doc_settings.md SE13): the colour scheme, high contrast and the nine fixed
//! accents, written only through `athanor_style::appearance::apply`, which writes the GNOME
//! keys and `org.athanor.desktop.appearance` in VL4's order and the compositor's half; the page
//! never writes `CosmicTheme`. No font row: text size is the Accessibility page's. The accent
//! "from the wallpaper" is absent (maintainer decision, 2026-12-18: rows whose writer does not
//! exist are absent): no code extracts the wallpaper's colour yet (VL3), so the mode would
//! store a choice that computes nothing. Picking an accent here sets the fixed mode.

use athanor_sal::{Event, Kind, Rgba, Ui, WidgetId};
use athanor_style::appearance::{self, Accent, AccentMode, Appearance};
use athanor_sulphur_client::theme;

use super::{not_saved, Bind, Bound, Ctx, Page, RowSpec};
use crate::i18n::tr;
use crate::row;

const PAGE: &str = "appearance";
/// A swatch's side, in logical pixels.
const SWATCH: f32 = 32.0;

/// What a control of the page writes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    Scheme,
    Contrast,
    Accent(Accent),
}

/// The row a refusal is shown on: the accents share one.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Scheme,
    Contrast,
    Accent,
}

impl Bind for Control {
    type Slot = Row;

    fn slot(self) -> Option<Row> {
        Some(match self {
            Control::Scheme => Row::Scheme,
            Control::Contrast => Row::Contrast,
            Control::Accent(_) => Row::Accent,
        })
    }
}

/// The Appearance page, with nothing drawn yet.
pub fn new() -> Box<dyn Page> {
    Box::new(AppearancePage {
        shown: Appearance::default(),
        bound: Bound::default(),
    })
}

/// The page of SE13's Appearance half.
pub struct AppearancePage {
    /// The appearance as it was read when the page was drawn.
    shown: Appearance,
    bound: Bound<Control>,
}

/// The name of an accent, as a person reads it.
fn accent_name(accent: Accent) -> String {
    match accent {
        Accent::Blue => tr("Blue"),
        Accent::Teal => tr("Teal"),
        Accent::Green => tr("Green"),
        Accent::Yellow => tr("Yellow"),
        Accent::Orange => tr("Orange"),
        Accent::Red => tr("Red"),
        Accent::Pink => tr("Pink"),
        Accent::Purple => tr("Purple"),
        Accent::Slate => tr("Slate"),
    }
}

impl AppearancePage {
    fn write(&self, control: Control, ui: &Ui, id: WidgetId) -> std::io::Result<()> {
        match control {
            Control::Scheme => {
                let dark = ui.chosen(id) == Some(1);
                appearance::apply(|choice| choice.dark = dark, theme::write)
            }
            Control::Contrast => {
                let on = ui.is_active(id);
                appearance::apply(|choice| choice.high_contrast = on, theme::write)
            }
            Control::Accent(accent) => appearance::apply(
                |choice| {
                    choice.accent = accent;
                    choice.accent_mode = AccentMode::Fixed;
                },
                theme::write,
            ),
        }
    }
}

impl Page for AppearancePage {
    fn leave(&mut self) {
        self.bound.saved();
    }

    fn refusal(&mut self) -> Option<String> {
        self.bound.refusal()
    }

    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        self.shown = Appearance::read();
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Appearance"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let body = row::column(ui, column);

        let items = [tr("Light"), tr("Dark")];
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        let spec = RowSpec {
            control: Control::Scheme,
            title: &tr("Colour scheme"),
            note: String::new(),
        };
        self.bound.drop_down(
            ui,
            body,
            ctx.look,
            spec,
            &items,
            usize::from(self.shown.dark),
        );
        let spec = RowSpec {
            control: Control::Contrast,
            title: &tr("High contrast"),
            note: tr("Stronger colours and outlines"),
        };
        self.bound.switch(ui, body, spec, self.shown.high_contrast);

        let heading = tr("Accent colour");
        row::heading(ui, body, ctx.look, &heading);
        let grid = ui.grid(body, &heading);
        for accent in Accent::ALL {
            let rgb = accent.rgb();
            let tile = ui.grid_swatch(
                grid,
                &accent_name(accent),
                Rgba::rgb(rgb.red, rgb.green, rgb.blue),
                SWATCH,
            );
            self.bound.push(tile, Control::Accent(accent));
            if accent == self.shown.accent {
                // The selection of a draw is not a pick: no event reaches the page.
                let _unchanged = ui.select_row(tile);
            }
        }
        if let Some(error) = self.bound.error(Control::Accent(self.shown.accent)) {
            let note = ui.add(body, Kind::Label(not_saved(error)));
            ctx.look.note(ui, note);
            // It comes and goes, and the switch beside it stays the same.
            ui.set_key(note, "not saved");
        }
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        let (Event::Toggled(id) | Event::Changed(id) | Event::Selected(id)) = *event else {
            return;
        };
        let Some(control) = self.bound.find(id) else {
            return;
        };
        if control == Control::Accent(self.shown.accent)
            && self.shown.accent_mode == AccentMode::Fixed
        {
            return;
        }
        match self.write(control, ui, id) {
            Ok(()) => {
                self.bound.saved_at(control);
            }
            Err(error) => {
                tracing::error!(%error, ?control, "cannot write an appearance setting");
                self.bound.refuse(control, error.to_string());
            }
        }
        // Drawn again from the store, so a control shows what holds, with the reason.
        ctx.dirty.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::test_harness::Harness;

    #[test]
    fn a_refused_accent_leaves_the_switch_beside_it_the_same() {
        let mut page = AppearancePage {
            shown: Appearance::default(),
            bound: Bound::default(),
        };
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let focus = Some(harness.switch("High contrast"));
        harness.ui.set_focus(focus);
        assert_eq!(harness.ui.focus(), focus);
        let accent = Control::Accent(page.shown.accent);
        page.bound.refuse(accent, "locked".to_owned());
        harness.draw(&mut page);
        assert!(harness.labels().contains(&not_saved("locked")));
        let now = harness.switch("High contrast");
        assert_eq!(harness.ui.focus(), Some(now));
    }
}
