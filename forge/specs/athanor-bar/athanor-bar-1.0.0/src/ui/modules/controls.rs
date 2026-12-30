//! What the bar's popovers hold the pages of athanor-controls with (doc_bar.md, BR3): the theme
//! and the look of a page. The bar polls an open page's [`Module::changed`](super::Module::changed),
//! as each page follows its model itself.

use athanor_apps::sal::Icons;
use athanor_controls::sal::widgets::{column, failure_note, Look};
use athanor_controls::sal::Turn;
use athanor_sal::{Image, Rgba, TextStyle, Theme, Ui, WidgetId};
use athanor_style::sal;

use super::{Cx, Reply, ICON};
use crate::ui::look;

/// The room between a page's radio rows, for the GTK popover's 30 px apart (measured on the
/// goldens of bar-battery at scale 1).
const RADIO_GAP: f32 = 2.25;

/// The least width of a page's sliders: under GTK's, so that, as in the GTK popover, the widest
/// row of switches and labels sets the popover's width and the sliders take it.
const SLIDER_WIDTH: f32 = 160.0;

/// The room between a page row's icon and its name, as the GTK popover's row box: 8 px,
/// measured on the goldens of bar-network at scale 1.
const ROW_GAP: f32 = 8.0;

/// The popover's theme for a page: flat buttons on the popover's fill, as the GTK popover's
/// device rows, where the bar's own buttons sit on a chip.
pub fn theme(popover: &Theme) -> Theme {
    let mut theme = popover.clone();
    theme.surface = popover.island;
    theme.field_width = SLIDER_WIDTH;
    theme
}

/// The popover's theme for a page of rows, the network's and Bluetooth's: flat buttons on the
/// popover's fill, a row's icon [`ROW_GAP`] from its name, and the theme's field width for the
/// password prompt's entry.
pub fn rows(popover: &Theme) -> Theme {
    let mut theme = popover.clone();
    theme.surface = popover.island;
    theme.gap = ROW_GAP;
    theme
}

/// A page's popover, what the page goes under, and what it is drawn with: the bar's icons at a
/// module's size and the output's scale, in their right-to-left variant when it reads that way,
/// and secondary lines in the caption's size and the popovers' ink2, as calmo's
/// `bar-popover-note`. With the bar at the bottom the popover grows upwards, so the page has the
/// note of a failure above it, where it moves no control.
pub fn popover<'a>(name: &str, theme: Theme, cx: &'a mut Cx) -> (Ui, WidgetId, Look<'a>) {
    let (mut ui, frame) = look::popover(name, theme, cx.rtl, cx.top);
    let (under, above) = if cx.top {
        (frame, None)
    } else {
        // The page's own room between its rows, which the frame's is not.
        let under = column(&mut ui, frame);
        let above = failure_note(&mut ui, under);
        (under, Some(above))
    };
    let look = look(cx.icons, cx.scale, cx.rtl, cx.secondary, above);
    (ui, under, look)
}

fn look(
    icons: &mut Icons,
    scale: u16,
    rtl: bool,
    secondary: Rgba,
    above: Option<WidgetId>,
) -> Look<'_> {
    Look {
        icon: Box::new(move |name| image(icons, name, scale, rtl)),
        icon_size: f32::from(ICON),
        caption: TextStyle {
            scale: sal::size::CAPTION.scale,
            weight: sal::size::CAPTION.weight,
            features: Vec::new(),
        },
        secondary,
        radio_gap: Some(RADIO_GAP),
        above,
    }
}

/// The icon `name` at a module's size and `scale`, in its right-to-left variant when `rtl`.
pub fn image(icons: &mut Icons, name: &str, scale: u16, rtl: bool) -> Option<Image> {
    let name = icons.reading(name, ICON, scale, rtl);
    icons.image(&name, ICON, scale)
}

/// What the bar does after a page's `turn`: a popover keeps its size once open, so a page that
/// built its widgets again, or whose widgets set in place changed the layout's size
/// (`resized`, run only then), is built again at the new size; else `stay` says. A close the
/// page asked for wins over either reopen, and `stay` consumes it.
pub fn after_turn(
    turn: Turn,
    resized: impl FnOnce() -> bool,
    stay: impl FnOnce() -> Reply,
) -> Reply {
    let reopening = match turn {
        Turn::Rebuild => true,
        Turn::Updated => resized(),
        Turn::Unchanged => false,
    };
    match stay() {
        Reply::Stay if reopening => Reply::Reopen,
        reply => reply,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use athanor_layout::preset::Preset;
    use athanor_sal::Kind;
    use athanor_style::appearance::Appearance;

    use super::super::Module;
    use super::*;

    /// The widgets of `ui` that are shown, in reading order.
    fn shown(ui: &Ui) -> Vec<WidgetId> {
        let mut found = Vec::new();
        let mut left = vec![Ui::ROOT];
        while let Some(id) = left.pop() {
            if ui.is_visible(id) {
                found.push(id);
                left.extend(ui.widget(id).children.iter().rev());
            }
        }
        found
    }

    /// A failure's note leaves each control of the popover of the module `made` makes as far
    /// from the bar as it was, with the bar at the top and at the bottom of its output: the
    /// popover grows away from the bar, and the control stays under the pointer.
    pub fn a_note_moves_no_control<M: Module>(made: impl FnOnce() -> M) {
        let context = glib::MainContext::new();
        let run = || {
            let mut module = made();
            for _ in 0..50 {
                while context.iteration(false) {}
            }
            let theme = look::look(&Appearance::default(), Preset::Float).popover;
            let mut icons = Icons::new("Adwaita", theme.text);
            for top in [true, false] {
                let mut cx = Cx {
                    icons: &mut icons,
                    theme: &theme,
                    secondary: theme.text,
                    rtl: false,
                    top,
                    scale: 1,
                    connector: None,
                };
                let mut ui = module.open(&mut cx).expect("the popover");
                let places = |ui: &mut Ui| -> Vec<f32> {
                    let (_, height) = ui.layout();
                    let controls = shown(ui).into_iter();
                    let controls = controls.filter(|&id| ui.widget(id).is_focusable());
                    let at = controls.map(|id| ui.widget(id).rect.y);
                    at.map(|y| if top { y } else { height - y }).collect()
                };
                let before = places(&mut ui);
                assert!(!before.is_empty(), "the popover has a control");
                let mut left = vec![Ui::ROOT];
                let note = std::iter::from_fn(|| {
                    let id = left.pop()?;
                    left.extend(&ui.widget(id).children);
                    Some(id)
                })
                .find(|&id| {
                    matches!(&ui.widget(id).kind, Kind::Label(text)
                        if text == "The action did not complete.")
                })
                .expect("the note of a failure");
                ui.set_visible(note, true);
                assert_eq!(places(&mut ui), before, "with the bar at the top: {top}");
            }
        };
        context
            .with_thread_default(run)
            .expect("a new context is free to own");
    }

    #[test]
    fn a_page_set_in_place_reopens_the_popover_only_when_its_size_changed() {
        let stay = || Reply::Close;
        assert_eq!(
            after_turn(Turn::Updated, || true, || Reply::Stay),
            Reply::Reopen
        );
        assert_eq!(
            after_turn(Turn::Updated, || true, stay),
            Reply::Close,
            "a close wins"
        );
        assert_eq!(after_turn(Turn::Updated, || false, stay), Reply::Close);
        assert_eq!(
            after_turn(Turn::Rebuild, || false, || Reply::Stay),
            Reply::Reopen
        );
        assert_eq!(
            after_turn(Turn::Rebuild, || false, stay),
            Reply::Close,
            "a close wins"
        );
        assert_eq!(
            after_turn(Turn::Unchanged, || panic!("no turn, no layout"), stay),
            Reply::Close
        );
    }

    #[test]
    fn a_page_draws_its_buttons_on_the_popover_fill() {
        let popover = look::look(&Appearance::default(), Preset::Float).popover;
        for page in [theme(&popover), rows(&popover)] {
            assert_eq!(page.surface, popover.island);
            assert_eq!(page.island, popover.island, "the frame is the popover's");
        }
        assert_eq!(rows(&popover).gap, ROW_GAP);
        assert_eq!(
            rows(&popover).field_width,
            popover.field_width,
            "the entry keeps its width"
        );
        assert_eq!(theme(&popover).field_width, SLIDER_WIDTH);
    }
}
