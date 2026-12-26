//! Fits a lock surface's widgets in its output (doc_lock_and_prompts.md, LP6). An output at a
//! large scale is small in logical pixels, 320 by 180 for 1280x720 at 400 %, and what does not
//! fit a lock surface is cut at its edges. Where the card has no room for its whole
//! look, it gives up, in this order, the time and the date, the initial, the space between its
//! lines, then the top line and the name; then its text gets smaller. A top line, time or date
//! wider than the output, as on one turned on its side, and than everything else on the card, goes
//! first and alone; a card still too wide, but not too tall, gives up nothing more and only its
//! text gets smaller. The field, whose Caps Lock warning stands inside it, the notice, the chip
//! and the buttons are never given up; the open menu hides the power row (`card::show_menu`),
//! whatever the output.

use athanor_sal::{Theme, Ui, WidgetId};

use crate::screen::Widgets;

/// The space around and between the widgets once the card is closed up.
const CLOSE: f32 = 4.0;
/// How much smaller the text gets at each try.
const SMALLER: f32 = 0.95;
/// The smallest share of the text's size tried: an output it does not fit shows no lock a person
/// could read, and is cut at its edges.
const LEAST: f32 = 0.2;
/// What a card gives up before its text gets smaller, one more at each level.
const LEVELS: u8 = 4;

/// The theme's lengths where the output has room for the whole look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    /// The text's size.
    pub font_size: f32,
    padding: f32,
    margin: f32,
    section_gap: f32,
    gap: f32,
    field_width: f32,
}

impl Room {
    /// The lengths of `theme`.
    pub fn of(theme: &Theme) -> Room {
        Room {
            font_size: theme.font_size,
            padding: theme.padding,
            margin: theme.margin,
            section_gap: theme.section_gap,
            gap: theme.gap,
            field_width: theme.field_width,
        }
    }
}

/// Lays `ui` out in the size its output configured, `ui.min_width` by `ui.min_height`: the whole
/// look where there is room or no size yet, and otherwise the most of it that fits.
pub fn fit(ui: &mut Ui, widgets: &Widgets) {
    let output = (ui.min_width, ui.min_height);
    if output.0 > 0.0 && output.1 > 0.0 {
        // Without a least size the layout reports the widgets' own.
        (ui.min_width, ui.min_height) = (0.0, 0.0);
        let mut level = 0;
        let mut share = 1.0;
        let mut wide = Vec::new();
        loop {
            look(ui, widgets, level, share);
            for line in &wide {
                ui.set_visible(*line, false);
            }
            let (width, height) = ui.layout();
            if (width <= output.0 && height <= output.1) || share <= LEAST {
                break;
            }
            // A surface without the card has nothing but its time and date.
            let card = widgets.card.is_some();
            let line = if card && width > output.0 {
                widest(ui, widgets, width)
            } else {
                None
            };
            if let Some(line) = line {
                wide.push(line);
            } else if card && height > output.1 && level < LEVELS {
                level = level.saturating_add(1);
            } else {
                share = (share * SMALLER).max(LEAST);
            }
        }
        (ui.min_width, ui.min_height) = output;
    }
    ui.layout();
}

/// The line the card can give up, of those shown, that makes it `width` wide: without it the card
/// is narrower.
fn widest(ui: &mut Ui, widgets: &Widgets, width: f32) -> Option<WidgetId> {
    [widgets.top_start, widgets.time, widgets.date]
        .into_iter()
        .filter_map(|id| ui.widget(id).parent)
        .collect::<Vec<_>>()
        .into_iter()
        .find(|line| {
            if !ui.is_visible(*line) {
                return false;
            }
            ui.set_visible(*line, false);
            let narrower = ui.layout().0 < width;
            ui.set_visible(*line, true);
            narrower
        })
}

/// Puts the whole look back, for texts to be measured in it before the next [`fit`].
pub fn whole(ui: &mut Ui, widgets: &Widgets) {
    look(ui, widgets, 0, 1.0);
}

/// The look at `level`, its text `share` of its size.
fn look(ui: &mut Ui, widgets: &Widgets, level: u8, share: f32) {
    let line = |ui: &Ui, id: WidgetId| ui.widget(id).parent;
    let mut shown = vec![
        (line(ui, widgets.time), level < 1),
        (line(ui, widgets.date), level < 1),
        (line(ui, widgets.top_start), level < 4),
    ];
    let room = &widgets.room;
    let gap = if level < 3 { room.gap } else { CLOSE };
    if let Some(card) = &widgets.card {
        // The open menu has the initial's room already (`card::show_menu`).
        let initial = level < 2 && !ui.is_visible(card.menu);
        shown.push((card.initial.and_then(|id| line(ui, id)), initial));
        shown.push((card.name.and_then(|id| line(ui, id)), level < 4));
        ui.set_spacing(card.menu, Some(gap * share));
    }
    for (id, visible) in shown {
        if let Some(id) = id {
            ui.set_visible(id, visible);
        }
    }
    let theme = &mut ui.theme;
    theme.font_size = room.font_size * share;
    theme.padding = room.padding * share;
    theme.gap = gap * share;
    (theme.margin, theme.section_gap) = if level < 3 {
        (room.margin, room.section_gap)
    } else {
        (CLOSE * share, CLOSE * share)
    };
    theme.field_width = room.field_width * share;
}
