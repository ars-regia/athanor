//! Accessibility on AccessKit: every widget is one node, and assistive technologies act through
//! the same paths as the keyboard and the pointer.

use crate::focus::list_stop;
use crate::widget::{Event, Kind, Mark, Priority, RootRole, Ui, WidgetId, WindowButton};
use accesskit::{
    Action, ActionData, ActionRequest, HasPopup, Live, Node, NodeId, Orientation, Rect, Role,
    TextPosition, TextSelection, Toggled, TreeId, TreeInfo, TreeUpdate,
};
use std::ops::Range;
use std::sync::Mutex;

/// The bits of a node id below which its widget's number lies: the line of a text run lies above,
/// and the announcement's bit 63 above that.
const WIDGET_BITS: u32 = 40;

/// The AccessKit node id of a widget: a number no other widget of the program had before it, but
/// the one of the same item before its view was drawn again ([`Ui::set_key`]). So the item keeps
/// its node wherever it moves, and a node an assistive technology cached for one since removed
/// names no widget. The root's is always 0.
pub fn node_id(ui: &Ui, id: WidgetId) -> NodeId {
    ui.widget(id).node
}

/// The node of line `line` of a field's text, beside the widgets' ids: a single-line field has
/// one line, a text area one per line as it is seen.
// ponytail: 23 bits of line, past 8 million lines a run would reach the announcement's bit.
pub fn text_run_id(ui: &Ui, id: WidgetId, line: usize) -> NodeId {
    NodeId(node_id(ui, id).0 | (line as u64 + 1) << WIDGET_BITS)
}

/// The widget `node` names, which stands for what the node was published for: `None` for a node
/// of a text run or of the announcement, an unknown one, or once that item was removed.
pub(crate) fn widget_of(ui: &Ui, node: NodeId) -> Option<WidgetId> {
    ui.ids().find(|&id| node_id(ui, id) == node)
}

/// The node of a list row's label, beside the widgets' ids: a row is neither a label nor a field
/// and has no text runs, so it takes the id of a first one.
#[cfg(test)]
pub fn row_label_id(ui: &Ui, id: WidgetId) -> NodeId {
    text_run_id(ui, id, 0)
}

/// The node of the root's announcement ([`Ui::announce`]), beside the widgets' ids and their
/// text runs, which never reach it.
const ANNOUNCEMENT: NodeId = NodeId(u64::MAX);

/// The node of widget `id`, with its bounds in physical pixels at `scale`. The match is
/// exhaustive, so a new kind of widget cannot be added without its node.
pub fn node(ui: &Ui, id: WidgetId, scale: f64) -> Node {
    let widget = ui.widget(id);
    let mut node = match &widget.kind {
        Kind::Column if id == Ui::ROOT => {
            let mut node = Node::new(match ui.root_role {
                RootRole::Window => Role::Window,
                RootRole::Status => Role::Status,
                RootRole::AlertDialog => Role::AlertDialog,
                RootRole::Dialog => Role::Dialog,
            });
            node.set_label(ui.title.as_str());
            if ui.modal {
                node.set_modal();
            }
            node
        }
        Kind::Column
        | Kind::Row
        | Kind::TitleBar
        | Kind::Island { .. }
        | Kind::Inline { .. }
        | Kind::CenterBox
        | Kind::Fixed { .. } => Node::new(Role::GenericContainer),
        // GTK's calendar reaches AT-SPI as an unnamed panel, which AccessKit's Group is; a
        // GenericContainer would leave no node at all (accesskit_consumer, filters.rs).
        Kind::Calendar(_) => Node::new(Role::Group),
        // A group named by its label, as the GTK twin's horizontal box with the group role.
        Kind::TimeEntry(entry) => {
            let mut node = Node::new(Role::Group);
            node.set_label(entry.label.as_str());
            node.set_orientation(Orientation::Horizontal);
            node
        }
        // GTK's SpinButton: its value, its range and the actions that step or set it.
        Kind::TimeField(field) => {
            let mut node = Node::new(Role::SpinButton);
            node.set_label(field.name.as_str());
            node.set_numeric_value(f64::from(field.value));
            node.set_min_numeric_value(f64::from(field.min));
            node.set_max_numeric_value(f64::from(field.max));
            node.set_numeric_value_step(1.0);
            node.set_orientation(Orientation::Horizontal);
            for action in [Action::Increment, Action::Decrement, Action::SetValue] {
                node.add_action(action);
            }
            node
        }
        Kind::Alert(name) => {
            // A column as a group is, and says so as GTK's vertical box does.
            let mut node = Node::new(Role::Alert);
            node.set_label(name.as_str());
            node.set_orientation(group_orientation(widget));
            node
        }
        Kind::Group(name) => {
            // A group stacks its children as a column, and says so as GTK's vertical box does,
            // unless the application lays it out as a row (Ui::set_horizontal).
            let mut node = Node::new(Role::Group);
            node.set_label(name.as_str());
            node.set_orientation(group_orientation(widget));
            node
        }
        Kind::Label(text) => {
            let mut node = Node::new(Role::Label);
            node.set_value(text.as_str());
            node
        }
        // A panel named for assistive technologies, of buttons that the arrows move: a list
        // box's or a radio group's arrows would change the selection (doc_settings.md SL7).
        Kind::Arrangement(arrangement) => {
            let mut node = Node::new(Role::Group);
            node.set_label(arrangement.name.as_str());
            node
        }
        // Named by its label, described by where it lies against the others.
        Kind::Output(label) => {
            let mut node = Node::new(Role::Button);
            node.set_label(label.as_str());
            node.add_action(Action::Click);
            node
        }
        // GTK's day and weekday labels; a day takes the focus, so it is named by its number too.
        Kind::CalendarCell(cell) => {
            let mut node = Node::new(Role::Label);
            node.set_value(cell.text.as_str());
            if let Some(mark) = cell.day {
                node.set_label(cell.text.as_str());
                node.set_selected(mark.selected);
            }
            node
        }
        Kind::WindowButton(button) => {
            let mut node = Node::new(Role::Button);
            let names = &ui.control_names;
            let (name, does) = match button {
                WindowButton::Minimize => (&names.minimize, &names.minimize_description),
                WindowButton::Close => (&names.close, &names.close_description),
            };
            node.set_label(name.as_str());
            node.set_description(does.as_str());
            node.add_action(Action::Click);
            node
        }
        Kind::Button(label)
        | Kind::IconButton { label, .. }
        | Kind::LabelledButton { label, .. } => {
            let mut node = Node::new(Role::Button);
            node.set_label(label.as_str());
            node.add_action(Action::Click);
            node
        }
        // A shortcut capture is named by what it shows: its prompt while it records, which it
        // also announces as it starts, and its label once it stops or is cancelled.
        Kind::Shortcut(capture) => {
            let mut node = Node::new(Role::Button);
            let shown = match capture.recording {
                Some(_) => &capture.prompt,
                None => &capture.label,
            };
            node.set_label(shown.as_str());
            node.add_action(Action::Click);
            node
        }
        Kind::Menu => Node::new(Role::Menu),
        Kind::MenuItem(label) => {
            let mut node = Node::new(Role::MenuItem);
            node.set_label(label.as_str());
            if let Some(accel) = widget.accelerator {
                node.set_keyboard_shortcut(accel.to_string());
            }
            node.add_action(Action::Click);
            node
        }
        // GTK's model buttons: a check or a radio menu item with its state; a submenu's item and
        // its page's title are menu items, expanded while the page is shown, as GTK sets them.
        Kind::MenuEntry { label, mark } => {
            let mut node = Node::new(match mark {
                Mark::Check(_) => Role::MenuItemCheckBox,
                Mark::Radio(_) => Role::MenuItemRadio,
                Mark::Submenu(_) | Mark::Back(_) => Role::MenuItem,
            });
            node.set_label(label.as_str());
            if let Some(accel) = widget.accelerator {
                node.set_keyboard_shortcut(accel.to_string());
            }
            match *mark {
                Mark::Check(on) | Mark::Radio(on) => {
                    node.set_toggled(if on { Toggled::True } else { Toggled::False });
                }
                Mark::Submenu(page) => {
                    node.set_has_popup(HasPopup::Menu);
                    node.set_expanded(ui.is_visible(page));
                }
                Mark::Back(_) => node.set_expanded(true),
            }
            node.add_action(Action::Click);
            node
        }
        // AccessKit's splitter is AT-SPI's separator.
        Kind::Separator => Node::new(Role::Splitter),
        // A swatch only decorates: its tile names it.
        Kind::Swatch { .. } => {
            let mut node = Node::new(Role::Image);
            node.set_hidden();
            node
        }
        // An image or a picture without a description only decorates: its node is hidden, so
        // assistive technologies skip it.
        Kind::Image { description, .. } | Kind::Picture { description, .. } => {
            let mut node = Node::new(Role::Image);
            if description.is_empty() {
                node.set_hidden();
            } else {
                node.set_label(description.as_str());
            }
            node
        }
        Kind::Tooltip(text) => {
            let mut node = Node::new(Role::Tooltip);
            node.set_label(text.as_str());
            node
        }
        // A button with a toggled state: AT-SPI shows it as a toggle button, pressed when
        // active, as GTK's ToggleButton; a radio as a radio button, checked when active, and as
        // a radio menu item in a menu, as a drop-down's items.
        Kind::Toggle {
            label,
            active,
            radio,
        } => {
            let in_menu = widget
                .parent
                .is_some_and(|p| matches!(ui.widget(p).kind, Kind::Menu));
            let mut node = Node::new(match (*radio, in_menu) {
                (true, true) => Role::MenuItemRadio,
                (true, false) => Role::RadioButton,
                (false, _) => Role::Button,
            });
            node.set_label(label.as_str());
            node.set_toggled(if *active {
                Toggled::True
            } else {
                Toggled::False
            });
            node.add_action(Action::Click);
            node
        }
        // A tile: a toggle button, as GTK's ToggleButton, pressed while on, and described by its
        // second line, as the GTK panel's tiles are.
        Kind::Tile(crate::tile::Tile {
            title: label,
            subtitle,
            active,
            ..
        }) => {
            let mut node = Node::new(Role::Button);
            node.set_label(label.as_str());
            if !subtitle.is_empty() {
                node.set_description(subtitle.as_str());
            }
            node.set_toggled(if *active {
                Toggled::True
            } else {
                Toggled::False
            });
            node.add_action(Action::Click);
            node
        }
        // A drop-down: a combo box, as GTK's DropDown, which names it by its chosen item and
        // gives the name an application sets as its description, through the tooltip GTK's
        // panels set to it; without an item it has no name, as GTK's, and Orca reads the
        // description. The value is the chosen item too, though AT-SPI reads no value of a combo
        // box (AccessKit#824). Its menu is announced by the popup state every widget with one
        // carries; a description or a tooltip set on the drop-down takes the place of its name
        // below.
        Kind::DropDown(drop) => {
            let mut node = Node::new(Role::ComboBox);
            let chosen = drop.chosen_text();
            if !chosen.is_empty() {
                node.set_label(chosen);
            }
            node.set_description(drop.name.as_str());
            node.set_value(chosen);
            node.add_action(Action::Click);
            node
        }
        // An icon toggle: a toggle button, as GTK's ToggleButton, pressed while on.
        Kind::IconToggle(crate::icon_toggle::IconToggle { label, active, .. }) => {
            let mut node = Node::new(Role::Button);
            node.set_label(label.as_str());
            node.set_toggled(if *active {
                Toggled::True
            } else {
                Toggled::False
            });
            node.add_action(Action::Click);
            node
        }
        // A check box or a switch with a toggled state, named by its label; a preference row's
        // switch is described by its second line, a label inside it (Ui::switch_row).
        Kind::Check { label, active } | Kind::Switch { label, active } => {
            let role = if matches!(widget.kind, Kind::Switch { .. }) {
                Role::Switch
            } else {
                Role::CheckBox
            };
            let mut node = Node::new(role);
            node.set_label(label.as_str());
            if let Some(line) = ui.switch_line(id) {
                node.set_description(line);
            }
            node.set_toggled(if *active {
                Toggled::True
            } else {
                Toggled::False
            });
            node.add_action(Action::Click);
            node
        }
        Kind::Slider(slider) => {
            let mut node = Node::new(Role::Slider);
            node.set_label(slider.name.as_str());
            node.set_numeric_value(slider.value);
            node.set_min_numeric_value(slider.min);
            node.set_max_numeric_value(slider.max);
            node.set_numeric_value_step(slider.step);
            node.set_orientation(Orientation::Horizontal);
            for action in [Action::Increment, Action::Decrement, Action::SetValue] {
                node.add_action(action);
            }
            node
        }
        // GTK's LevelBar: a level bar to AT-SPI, with a value and no action.
        Kind::Level(level) => {
            let mut node = Node::new(Role::Meter);
            node.set_label(level.name.as_str());
            node.set_numeric_value(level.value);
            node.set_min_numeric_value(0.0);
            node.set_max_numeric_value(level.max);
            node.set_orientation(Orientation::Horizontal);
            node
        }
        // A text area reaches AT-SPI as GTK's TextView does: a text input of several lines. A
        // password field is password text, as GTK's PasswordEntry, and its value and text runs
        // are its masks (password.rs).
        Kind::Field(field) | Kind::TextArea(field) => {
            let mut node = Node::new(if matches!(widget.kind, Kind::TextArea(_)) {
                Role::MultilineTextInput
            } else if field.is_password() {
                Role::PasswordInput
            } else {
                Role::TextInput
            });
            node.set_label(field.name.as_str());
            node.set_value(field.text());
            if !field.placeholder.is_empty() {
                node.set_placeholder(field.placeholder.as_str());
            }
            // A trusted password field and a typed field take only what is typed
            // (Ui::trusted_password, Ui::typed_field).
            if field.takes_assistive_value() {
                node.add_action(Action::SetValue);
            }
            // Its edit menu, as GTK 4.24's entry says; AT-SPI receives it through the patched
            // accesskit_atspi_common (vendor/accesskit_atspi_common/PATCHES.md, #638).
            node.set_has_popup(HasPopup::Menu);
            node
        }
        // How far the content is scrolled, in logical pixels, as GTK's ScrolledWindow.
        Kind::Scroll { height, offset } => {
            let mut node = Node::new(Role::ScrollView);
            // A hit test finds nothing of the content outside the viewport.
            node.set_clips_children();
            node.set_scroll_y(f64::from(*offset));
            node.set_scroll_y_min(0.0);
            node.set_scroll_y_max(f64::from((ui.content_height(id) - height).max(0.0)));
            node
        }
        Kind::List { name, grid, .. } => {
            let mut node = Node::new(Role::ListBox);
            node.set_label(name.as_str());
            // A grid reflows: its tiles are read by their place in the set, not by a column. Its
            // tiles run along rows, as GTK's horizontal FlowBox says of its own.
            if grid.is_some() {
                node.set_size_of_set(ui.visible_children(id).len());
                node.set_orientation(Orientation::Horizontal);
            }
            node
        }
        Kind::ListRow(text) => {
            let mut node = Node::new(Role::ListBoxOption);
            node.set_label(text.as_str());
            // As the rows of GTK's single-selection ListBox: selectable from the start, so
            // selected or not before the first selection as after it.
            let in_list = |&list: &WidgetId| matches!(ui.widget(list).kind, Kind::List { .. });
            if let Some(list) = widget.parent.filter(in_list) {
                node.set_selected(ui.selected(list) == Some(id));
            }
            if let Some((at, _)) = ui.grid_position(id) {
                node.set_position_in_set(at);
            }
            node.add_action(Action::Click);
            node
        }
        // A heading named by its text, which Orca's heading navigation finds, and no item of
        // the list (#1879); its text is also a label inside it, as a row's is.
        Kind::ListHeading(text) => {
            let mut node = Node::new(Role::Heading);
            node.set_label(text.as_str());
            node
        }
    };
    // The selected row of a list stands for the widget while it has the focus: a field that
    // moves the selection of the list under it, as a combo box's entry.
    if let Some(row) = ui.active_descendant(id) {
        node.set_active_descendant(node_id(ui, row));
    }
    let sensitive = ui.is_sensitive(id);
    // A list is focusable as GTK's ListBox is, while it has a row to take the focus.
    if (widget.is_focusable() || list_stop(ui, id).is_some()) && sensitive {
        node.add_action(Action::Focus);
    }
    if !sensitive {
        node.set_disabled();
    }
    if let Some(expanded) = widget.expanded {
        node.set_has_popup(HasPopup::Menu);
        node.set_expanded(expanded);
    }
    // A tile's second line stays its description over a tooltip, as the GTK panel sets the
    // description after the tooltip its name gives, and so does a preference row's.
    let second_line = matches!(&widget.kind, Kind::Tile(tile) if !tile.subtitle.is_empty())
        || ui.switch_line(id).is_some();
    if let Some(description) = ui.description(id).filter(|_| !second_line) {
        node.set_description(description);
    }
    if let Some(name) = &widget.name {
        node.set_label(name.as_str());
    }
    node.set_bounds(bounds(ui, id, scale));
    let shown = widget.children.iter().filter(|&&c| ui.shown(c));
    let mut children: Vec<NodeId> = shown.map(|&c| node_id(ui, c)).collect();
    children.extend((0..shown_labels(ui, id).len()).map(|n| text_run_id(ui, id, n)));
    if let Kind::Label(_) | Kind::TimeField(_) = &widget.kind {
        children.push(text_run_id(ui, id, 0));
    }
    if let Kind::Field(field) | Kind::TextArea(field) = &widget.kind {
        let lines = field.line_ranges();
        children.extend((0..lines.len()).map(|n| text_run_id(ui, id, n)));
        children.extend((0..ui.field_aids(id).len()).map(|n| aid_id(ui, id, n)));
        // The caret, which AT-SPI's caret offset gives and Orca reads the line of.
        if let Some((anchor, focus)) = field.selection() {
            let text = field.text();
            let at = |index| text_position(ui, id, &text, &lines, index);
            node.set_text_selection(TextSelection {
                anchor: at(anchor),
                focus: at(focus),
            });
        }
    }
    node.set_children(children);
    node
}

/// A field's committed text as one run per line as it is seen, which AT-SPI's Text and
/// EditableText interfaces read: AccessKit offers them only for a text input or a label with
/// runs. A line that ends in a newline holds it. A label's text is one run, so that it offers
/// the Text interface as GTK's labels do: Orca reads a focused list row's labels through it,
/// past the one its name repeats (`_generate_descendants`, Orca 49). A time field's text is
/// one run too, as GTK's SpinButton offers it: Orca speaks it, "07", over the value.
fn text_runs(ui: &Ui, id: WidgetId, scale: f64) -> Vec<(NodeId, Node)> {
    let run = |n: usize, line: &str| {
        let mut run = Node::new(Role::TextRun);
        let lengths: Vec<u8> = line.chars().map(|c| c.len_utf8() as u8).collect();
        run.set_value(line);
        run.set_character_lengths(lengths);
        // ponytail: every run has its widget's bounds; the line's own, when a screen reader
        // asks where a character is.
        run.set_bounds(bounds(ui, id, scale));
        (text_run_id(ui, id, n), run)
    };
    match &ui.widget(id).kind {
        Kind::Label(text) => vec![run(0, text.as_str())],
        Kind::TimeField(field) => vec![run(0, field.text.as_str())],
        Kind::Field(field) | Kind::TextArea(field) => {
            let text = field.text();
            let lines = field.line_ranges().into_iter().enumerate();
            lines
                .map(|(n, range)| run(n, text.get(range).unwrap_or_default()))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// The first line of the runs' space that the aids of a trusted password field take
/// ([`aid_id`]): a field of one line has a single run, and no text area reaches this far.
const AID_LINES: usize = 1 << 22;

/// The node of aid `n` of trusted password field `id` (`Ui::field_aids`): 0 is its eye, 1 its
/// Caps Lock warning.
pub fn aid_id(ui: &Ui, id: WidgetId, n: usize) -> NodeId {
    text_run_id(ui, id, AID_LINES.saturating_add(n))
}

/// The trusted password field whose eye `node` is ([`aid_id`]), while it shows it.
fn eye_of(ui: &Ui, node: NodeId) -> Option<WidgetId> {
    let field = widget_of(ui, NodeId(node.0 & ((1 << WIDGET_BITS) - 1)))?;
    (aid_id(ui, field, 0) == node && ui.is_trusted_field(field)).then_some(field)
}

/// The aids of trusted password field `id` inside it, where GTK's PasswordEntry holds its peek
/// icon and its Caps Lock icon (`Ui::field_aids`). The eye is a toggle button, pressed while the
/// characters show, named Show Text, or Hide Text then, and clicked as the pointer clicks it
/// ([`Ui::do_action`]); like GTK's peek icon it is no stop of the Tab key, and the keyboard
/// reaches it as the Show Text item of the field's menu. The warning is an image named Caps
/// Lock is on. The names are the application's ([`Ui::set_field_aid_names`]), GTK's English
/// by default.
fn aids(ui: &Ui, id: WidgetId, scale: f64) -> Vec<(NodeId, Node)> {
    let shown = ui.is_peeking(id);
    let names = &ui.aid_names;
    let eye = if shown { &names.hide } else { &names.show };
    let names = [eye, &names.caps_lock];
    let aids = ui.field_aids(id).into_iter().zip(names).enumerate();
    aids.map(|(n, (r, name))| {
        let mut image = if n == 0 {
            let mut eye = Node::new(Role::Button);
            eye.set_toggled(if shown { Toggled::True } else { Toggled::False });
            eye.add_action(Action::Click);
            eye
        } else {
            Node::new(Role::Image)
        };
        image.set_label(name);
        image.set_bounds(Rect {
            x0: f64::from(r.x) * scale,
            y0: f64::from(r.y) * scale,
            x1: f64::from(r.x + r.w) * scale,
            y1: f64::from(r.y + r.h) * scale,
        });
        (aid_id(ui, id, n), image)
    })
    .collect()
}

/// The orientation a group or an alert says: see [`Ui::set_horizontal`].
fn group_orientation(widget: &crate::widget::Widget) -> Orientation {
    if widget.horizontal {
        Orientation::Horizontal
    } else {
        Orientation::Vertical
    }
}

/// The texts widget `id` shows as labels inside it: a list heading's, a list row's unless it
/// shows widgets of its own, a labelled button's when it shows one, and a tile's title and its
/// second line, as the GtkLabels inside the GTK panel's tiles.
fn shown_labels(ui: &Ui, id: WidgetId) -> Vec<&str> {
    match &ui.widget(id).kind {
        Kind::ListRow(text) | Kind::ListHeading(text) if has_row_label(ui, id) => vec![text],
        Kind::LabelledButton { text, .. } if !text.is_empty() => vec![text],
        Kind::Tile(tile) => [&tile.title, &tile.subtitle]
            .into_iter()
            .filter(|text| !text.is_empty())
            .map(String::as_str)
            .collect(),
        _ => Vec::new(),
    }
}

/// A list row's text as a label inside the row, as GTK's ListBox holds a GtkLabel in each of its
/// rows: AT-SPI reads the row as a list item named by its text, and the text as that label. A
/// labelled button's text is a label inside it the same way, as the GtkLabel of a GTK button
/// whose name is set apart, and a tile's two lines are two labels inside it.
fn row_labels(ui: &Ui, id: WidgetId, scale: f64) -> Vec<(NodeId, Node)> {
    let labels = shown_labels(ui, id).into_iter().enumerate();
    labels
        .map(|(n, text)| {
            let mut label = Node::new(Role::Label);
            label.set_value(text);
            label.set_bounds(bounds(ui, id, scale));
            (text_run_id(ui, id, n), label)
        })
        .collect()
}

/// Whether row or heading `id` holds its text as a label: a row that shows widgets of its own
/// has them in its place.
fn has_row_label(ui: &Ui, id: WidgetId) -> bool {
    let widget = ui.widget(id);
    match widget.kind {
        Kind::ListHeading(_) => true,
        Kind::ListRow(_) => ui.visible_children(id).is_empty(),
        _ => false,
    }
}

/// Byte `index` of field `id`'s `text`, split in `lines` as its runs, as a run and a character
/// in it: the line that holds the index, or the last line for the end of the text.
fn text_position(
    ui: &Ui,
    id: WidgetId,
    text: &str,
    lines: &[Range<usize>],
    index: usize,
) -> TextPosition {
    let line = lines.iter().position(|r| r.contains(&index));
    let line = line.unwrap_or(lines.len().saturating_sub(1));
    let start = lines.get(line).map_or(0, |r| r.start);
    TextPosition {
        node: text_run_id(ui, id, line),
        character_index: text.get(start..index).map_or(0, |s| s.chars().count()),
    }
}

/// Widget `id`'s rectangle in physical pixels at `scale`.
fn bounds(ui: &Ui, id: WidgetId, scale: f64) -> Rect {
    let r = ui.widget(id).rect;
    Rect {
        x0: f64::from(r.x) * scale,
        y0: f64::from(r.y) * scale,
        x1: f64::from(r.x + r.w) * scale,
        y1: f64::from(r.y + r.h) * scale,
    }
}

/// The announcement of [`Ui::announce`]: a live region, polite or assertive as its priority,
/// which the AT-SPI bridge announces as the node is added (`accesskit_atspi_common`,
/// `adapter.rs`, `add_node`).
fn announcement(ui: &Ui, scale: f64) -> Option<(NodeId, Node)> {
    let (text, priority) = ui.announcement.as_ref()?;
    let mut node = Node::new(Role::Label);
    node.set_value(text.as_str());
    node.set_live(match priority {
        Priority::Polite => Live::Polite,
        Priority::Assertive => Live::Assertive,
    });
    node.set_bounds(bounds(ui, Ui::ROOT, scale));
    Some((ANNOUNCEMENT, node))
}

/// The updates that publish `ui`, in order. With an announcement asked for, the first adds it to
/// the tree, as a child of the root, and the second removes it: the bridge announces the text
/// once and keeps no stale copy of it in the tree. The announcement is taken, unless the
/// adapter cannot hear it yet (`hears` false, as one not active, which drops every update):
/// it then stays pending for the first publish the adapter hears (#1267).
pub fn tree_updates(ui: &mut Ui, scale: f64, hears: bool) -> Vec<TreeUpdate> {
    let mut updates = Vec::with_capacity(2);
    if let Some(live) = announcement(ui, scale).filter(|_| hears) {
        let mut update = tree_update(ui, scale);
        let root = node_id(ui, Ui::ROOT);
        for (_, node) in update.nodes.iter_mut().filter(|(id, _)| *id == root) {
            node.push_child(ANNOUNCEMENT);
        }
        update.nodes.push(live);
        updates.push(update);
        ui.announcement = None;
    }
    updates.push(tree_update(ui, scale));
    updates
}

/// The last update of a surface leaving the accessibility tree: the tree as it stands with its
/// root hidden, so the bridge removes the root and every node under it, each defunct, out of
/// the cache and its objects unregistered from the bus (`accesskit_atspi_common`, `adapter.rs`,
/// `node_updated`). Dropping the adapter alone unregisters none of them.
pub fn withdrawn(ui: &Ui, scale: f64) -> TreeUpdate {
    let mut update = tree_update(ui, scale);
    let root = node_id(ui, Ui::ROOT);
    for (_, node) in update.nodes.iter_mut().filter(|(id, _)| *id == root) {
        node.set_hidden();
    }
    update
}

/// What a surface leaving the accessibility tree asks of its adapter: `accesskit_unix`'s, and
/// in the tests the AT-SPI bridge's under it.
pub trait Bridge {
    /// Tells the adapter whether its window is the focused one.
    fn set_focused(&mut self, focused: bool);
    /// Applies `update`, if the adapter is active.
    fn apply(&mut self, update: TreeUpdate);
}

impl Bridge for accesskit_unix::Adapter {
    fn set_focused(&mut self, focused: bool) {
        self.update_window_focus_state(focused);
    }

    fn apply(&mut self, update: TreeUpdate) {
        self.update_if_active(|| update);
    }
}

/// Takes a surface out of the accessibility tree before its adapter is dropped, which alone
/// unregisters none of its nodes: its window is deactivated if it is the `focused` one, then
/// its nodes are withdrawn. An adapter not active yet, its activation still queued on the bus
/// thread, would register the whole of `initial` there and leave it: it gets no tree instead,
/// and stays pending until it is dropped (`accesskit_unix` 0.24, `activate_adapter`). An
/// announcement not yet published is dropped: out of the tree, a surface announces nothing.
pub fn leave(
    adapter: &mut impl Bridge,
    initial: &Mutex<Option<TreeUpdate>>,
    ui: &mut Ui,
    scale: f64,
    focused: bool,
) {
    ui.announcement = None;
    // Before the update, so that an activation from here on finds no tree.
    // ponytail: an activation between this and `apply` goes pending, and `apply` activates it
    // with the withdrawn tree, whose hidden root alone the bridge registers and keeps; that
    // window closes only if accesskit_unix unregisters a dropped adapter's nodes.
    if let Ok(mut tree) = initial.lock() {
        *tree = None;
    }
    if focused {
        adapter.set_focused(false);
    }
    adapter.apply(withdrawn(ui, scale));
}

/// The first tree of a surface coming back into the accessibility tree. An announcement asked
/// for while it was out is dropped, not heard as it comes back.
pub fn rejoining(ui: &mut Ui, scale: f64) -> TreeUpdate {
    ui.announcement = None;
    tree_update(ui, scale)
}

/// The whole tree of the visible widgets, as the adapter's first update and after every change.
/// It never holds the announcement, which only [`tree_updates`] adds: the bridge registers a live
/// region of the tree an adapter activates with without speaking it, and speaks one only as an
/// update adds it (`accesskit_atspi_common`, `adapter.rs`, `add_node`), so one pending as a
/// surface opens is heard at its first publication.
pub fn tree_update(ui: &Ui, scale: f64) -> TreeUpdate {
    let mut tree = TreeInfo::new(node_id(ui, Ui::ROOT));
    tree.toolkit_name = Some("athanor-sal".into());
    tree.toolkit_version = Some(env!("CARGO_PKG_VERSION").into());
    let shown = || ui.ids().filter(|&id| ui.is_visible(id));
    TreeUpdate {
        nodes: shown()
            .map(|id| (node_id(ui, id), node(ui, id, scale)))
            .chain(shown().flat_map(|id| text_runs(ui, id, scale)))
            .chain(shown().flat_map(|id| row_labels(ui, id, scale)))
            .chain(shown().flat_map(|id| aids(ui, id, scale)))
            .collect(),
        tree: Some(tree),
        tree_id: TreeId::ROOT,
        focus: node_id(ui, ui.focus().unwrap_or(Ui::ROOT)),
    }
}

/// The visible widgets that `update` leaves without a usable node: missing, of an unknown role,
/// or focusable without a name or with a blank one.
#[cfg(test)]
pub fn missing(ui: &Ui, update: &TreeUpdate) -> Vec<WidgetId> {
    ui.ids()
        .filter(|&id| ui.is_visible(id))
        .filter(|&id| {
            let Some((_, node)) = update.nodes.iter().find(|(n, _)| *n == node_id(ui, id)) else {
                return true;
            };
            node.role() == Role::Unknown
                || (ui.widget(id).is_focusable()
                    && node.label().is_none_or(|l| l.trim().is_empty()))
        })
        .collect()
}

impl Ui {
    /// Carries out an assistive technology's request on the widget it names, unless it is
    /// hidden or insensitive. A request for a node of a widget since removed is refused, and
    /// logged: it never reaches another item ([`node_id`]).
    pub(crate) fn do_action(&mut self, request: &ActionRequest) -> Option<Event> {
        if let Some(field) = eye_of(self, request.target_node) {
            if request.action == Action::Click && self.is_visible(field) && self.is_sensitive(field)
            {
                let shown = self.is_peeking(field);
                self.set_peek(field, !shown);
            }
            return None;
        }
        let Some(id) = widget_of(self, request.target_node) else {
            let node = request.target_node.0;
            if node >> WIDGET_BITS == 0 {
                self.widgets.warn(format_args!(
                    "no action on node {node}: its widget was removed"
                ));
            }
            return None;
        };
        if !self.is_visible(id) || !self.is_sensitive(id) {
            return None;
        }
        match (request.action, &request.data) {
            (Action::Click, _) => self.activate(id),
            // A list's focus goes to its stop, as the Tab key's does.
            (Action::Focus, _) => {
                self.set_focus(Some(list_stop(self, id).unwrap_or(id)));
                None
            }
            (Action::Increment, _) => self.step_value(id, 1).or_else(|| self.step_time(id, 1)),
            (Action::Decrement, _) => self.step_value(id, -1).or_else(|| self.step_time(id, -1)),
            (Action::SetValue, Some(ActionData::NumericValue(value))) => self
                .set_value(id, *value)
                .or_else(|| self.set_time_value(id, *value)),
            (Action::SetValue, Some(ActionData::Value(_))) if self.refuses_set_value(id) => None,
            (Action::SetValue, Some(ActionData::Value(value))) => self.set_field_text(id, value),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chooser;
    use crate::theme::Theme;

    #[test]
    fn every_widget_has_a_node() {
        let mut ui = Ui::new("Every kind", Theme::default(), false);
        let group = ui.add(Ui::ROOT, Kind::Group("Group".into()));
        ui.add(group, Kind::Label("Label".into()));
        let row = ui.add(group, Kind::Row);
        ui.add(row, Kind::Button("Button".into()));
        ui.add(
            row,
            Kind::Toggle {
                label: "Toggle".into(),
                active: true,
                radio: false,
            },
        );
        let field = ui.field(Ui::ROOT, "Field", "text");
        ui.add_title_bar();
        ui.layout();

        let hidden = ui.add(group, Kind::Button("Hidden".into()));
        ui.set_visible(hidden, false);
        ui.layout();
        let mut update = tree_update(&ui, 1.0);
        // Every visible widget, the field's text run and each label's.
        let visible: Vec<WidgetId> = ui.ids().filter(|&id| ui.is_visible(id)).collect();
        let label = |id: &&WidgetId| matches!(ui.widget(**id).kind, Kind::Label(_));
        let labels = visible.iter().filter(label).count();
        assert_eq!(update.nodes.len(), visible.len() + 1 + labels);
        assert!(update.nodes.iter().all(|(n, _)| *n != node_id(&ui, hidden)));
        assert_eq!(missing(&ui, &update), Vec::<WidgetId>::new());

        // The check notices a widget whose node is gone or nameless.
        update.nodes.retain(|(n, _)| *n != node_id(&ui, row));
        if let Some((_, node)) = update
            .nodes
            .iter_mut()
            .find(|(n, _)| *n == node_id(&ui, field))
        {
            node.clear_label();
        }
        assert_eq!(missing(&ui, &update), vec![row, field]);
        if let Some((_, node)) = update
            .nodes
            .iter_mut()
            .find(|(n, _)| *n == node_id(&ui, field))
        {
            node.set_label(" ");
        }
        assert_eq!(missing(&ui, &update), vec![row, field]);
    }

    #[test]
    fn a_picture_that_only_decorates_is_hidden() -> Result<(), crate::Error> {
        let mut ui = Ui::new("Wallpaper", Theme::default(), false);
        let pixel = || crate::Image::from_rgba8(1, 1, vec![0, 0, 0, 255]);
        let decorates = ui.picture(Ui::ROOT, pixel()?, "");
        let named = ui.picture(Ui::ROOT, pixel()?, "Hearth");
        ui.layout();
        let (decorates, named) = (node(&ui, decorates, 1.0), node(&ui, named, 1.0));
        assert_eq!(
            (decorates.role(), decorates.is_hidden()),
            (Role::Image, true)
        );
        assert_eq!((named.role(), named.is_hidden()), (Role::Image, false));
        assert_eq!(named.label(), Some("Hearth"));
        Ok(())
    }

    #[test]
    fn the_chooser_tree_has_roles_and_names() {
        let chooser = chooser::build(&athanor_i18n::Catalog::empty(), false);
        assert_eq!(chooser.choices.len(), 8);
        let ui = &chooser.ui;
        let update = tree_update(ui, 1.0);
        let node = |id: WidgetId| &update.nodes[id.index()].1;
        let named = |role: Role| {
            update
                .nodes
                .iter()
                .filter(|(_, n)| n.role() == role)
                .map(|(_, n)| n.label().unwrap_or_default().to_owned())
                .collect::<Vec<_>>()
        };

        assert_eq!(
            update.tree.as_ref().map(|t| t.root),
            Some(node_id(ui, Ui::ROOT))
        );
        assert_eq!(node(Ui::ROOT).role(), Role::Window);
        assert_eq!(node(Ui::ROOT).label(), Some("Layout"));
        assert_eq!(named(Role::Group), ["Style", "Panel", "Dock"]);
        assert_eq!(
            named(Role::Button),
            [
                "Island",
                "Bar",
                "Essential",
                "Top",
                "Bottom",
                "Visible",
                "Auto-hide",
                "None"
            ]
        );
        for group in ui
            .widget(Ui::ROOT)
            .children
            .iter()
            .filter(|&&g| node(g).role() == Role::Group)
        {
            assert_eq!(node(*group).orientation(), Some(Orientation::Vertical));
            let toggles: Vec<_> = descendants(ui, *group)
                .into_iter()
                .filter_map(|id| node(id).toggled())
                .collect();
            assert_eq!(
                toggles.iter().filter(|&&t| t == Toggled::True).count(),
                1,
                "one choice is pressed in {:?}",
                node(*group).label()
            );
        }
        assert_eq!(missing(ui, &update), Vec::<WidgetId>::new());
    }

    #[test]
    fn a_check_and_a_switch_read_as_gtks() {
        let mut ui = Ui::new("Choices", Theme::default(), false);
        let choice = |switch, label: &str, active| {
            let label = label.into();
            if switch {
                Kind::Switch { label, active }
            } else {
                Kind::Check { label, active }
            }
        };
        let check = ui.add(Ui::ROOT, choice(false, "Check", true));
        let switch = ui.add(Ui::ROOT, choice(true, "Switch", false));
        ui.layout();
        let update = tree_update(&ui, 1.0);
        let read = |id: WidgetId| {
            let n = &update.nodes[id.index()].1;
            (
                n.role(),
                n.label().map(str::to_owned),
                n.toggled(),
                n.supports_action(Action::Click),
            )
        };
        let (checked, off) = (Some(Toggled::True), Some(Toggled::False));
        assert_eq!(
            read(check),
            (Role::CheckBox, Some("Check".into()), checked, true)
        );
        assert_eq!(
            read(switch),
            (Role::Switch, Some("Switch".into()), off, true)
        );
        assert_eq!(missing(&ui, &update), Vec::<WidgetId>::new());
        let click = ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: node_id(&ui, switch),
            data: None,
        };
        assert_eq!(ui.do_action(&click), Some(Event::Toggled(switch)));
        assert!(ui.is_active(switch));
    }

    #[test]
    fn a_blank_second_line_leaves_a_plain_switch_and_the_applications_description() {
        let mut ui = Ui::new("Preferences", Theme::default(), false);
        let row = ui.switch_row(Ui::ROOT, "Wi-Fi", " ", true);
        let plain = ui.switch(Ui::ROOT, "Wi-Fi", true);
        for id in [row, plain] {
            ui.set_description(id, Some("Mine"));
        }
        ui.layout();
        let update = tree_update(&ui, 1.0);
        let node = |id| {
            let found = update.nodes.iter().find(|(n, _)| *n == node_id(&ui, id));
            found
                .map(|(_, n)| n.clone())
                .expect("a node for each widget shown")
        };
        let (row, plain) = (node(row), node(plain));
        assert_eq!(row.description(), Some("Mine"));
        assert_eq!(row.role(), plain.role());
        assert_eq!(row.label(), plain.label());
        assert_eq!(row.description(), plain.description());
        assert_eq!(row.toggled(), plain.toggled());
        assert_eq!(row.children(), plain.children(), "no second line inside it");
        assert!(row.children().is_empty());
        for action in [Action::Click, Action::Focus] {
            assert_eq!(row.supports_action(action), plain.supports_action(action));
        }
    }

    #[test]
    fn a_preference_row_reads_as_one_switch_named_by_its_title_and_described_by_its_second_line() {
        let mut ui = Ui::new("Preferences", Theme::default(), false);
        let row = ui.switch_row(Ui::ROOT, "Wi-Fi", "Connect to known networks", true);
        // A description the application sets gives way to the second line, as a tile's.
        ui.set_description(row, Some("Other"));
        ui.layout();
        let update = tree_update(&ui, 1.0);
        let switches: Vec<&Node> = update
            .nodes
            .iter()
            .map(|(_, n)| n)
            .filter(|n| n.role() == Role::Switch)
            .collect();
        let [switch] = switches[..] else {
            panic!("one switch, not {}", switches.len());
        };
        assert_eq!(switch.label(), Some("Wi-Fi"));
        assert_eq!(switch.description(), Some("Connect to known networks"));
        assert_eq!(switch.toggled(), Some(Toggled::True));
        assert!(switch.supports_action(Action::Click) && switch.supports_action(Action::Focus));
        // The title names the switch and no other node; the second line is the one label inside
        // it, as GTK's label beside its switch, and takes no action.
        let named = |text: &str| {
            let named = update.nodes.iter().map(|(_, n)| n);
            named
                .filter(|n| n.label() == Some(text) || n.value() == Some(text))
                .count()
        };
        assert_eq!(named("Wi-Fi"), 1);
        let of = |ui: &Ui, update: &TreeUpdate, id| {
            let found = update.nodes.iter().find(|(n, _)| *n == node_id(ui, id));
            found
                .map(|(_, n)| n.clone())
                .expect("a node for each widget shown")
        };
        let line = ui.widget(row).children[0];
        let label = of(&ui, &update, line);
        assert_eq!(
            (label.role(), label.value()),
            (Role::Label, Some("Connect to known networks"))
        );
        assert!(switch.children().contains(&node_id(&ui, line)));
        assert!(!label.supports_action(Action::Click) && !label.supports_action(Action::Focus));
        // The second line hidden, the switch is a plain one again: no description.
        ui.set_visible(line, false);
        ui.layout();
        let update = tree_update(&ui, 1.0);
        assert_eq!(of(&ui, &update, row).description(), Some("Other"));
        assert_eq!(missing(&ui, &update), Vec::<WidgetId>::new());
    }

    #[test]
    fn a_node_cached_for_a_removed_widget_never_reaches_the_one_in_its_slot() {
        let mut ui = Ui::new("Requests", Theme::default(), false);
        let column = ui.add(Ui::ROOT, Kind::Column);
        let old = ui.add(column, Kind::Button("Old".into()));
        ui.layout();
        let cached = node_id(&ui, old);
        assert!(tree_update(&ui, 1.0)
            .nodes
            .iter()
            .any(|(n, _)| *n == cached));
        let click = |node| ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: node,
            data: None,
        };
        // The application replaces the button, and the tree is published again; the assistive
        // technology still acts on the node it cached.
        ui.remove_children(column);
        let new = ui.add(column, Kind::Button("New".into()));
        ui.layout();
        let published = tree_update(&ui, 1.0);
        assert_eq!(new.index(), old.index(), "the slot is reused");
        assert_ne!(node_id(&ui, new), cached, "under another node");
        assert!(!published.nodes.iter().any(|(n, _)| *n == cached));
        assert_eq!(ui.do_action(&click(cached)), None);
        assert_ne!(ui.focus(), Some(new));
        // A request on the node published for the new button acts on it.
        assert_eq!(
            ui.do_action(&click(node_id(&ui, new))),
            Some(Event::Clicked(new))
        );
        // A text run's node names no widget, whatever its slot.
        assert_eq!(ui.do_action(&click(text_run_id(&ui, new, 0))), None);
    }

    #[test]
    fn a_slot_is_retired_before_a_cached_node_could_name_its_next_widget() {
        let mut ui = Ui::new("Requests", Theme::default(), false);
        let column = ui.add(Ui::ROOT, Kind::Column);
        let first = ui.add(column, Kind::Button("First".into()));
        let cached = node_id(&ui, first);
        // 65,535 removals bring the slot's generation to the last whose low 16 bits are its own.
        let mut last = first;
        for _ in 0..u16::MAX {
            ui.remove_children(column);
            last = ui.add(column, Kind::Button("Again".into()));
            assert_eq!(last.index(), first.index(), "the slot is reused");
        }
        assert_eq!(last.1, u32::from(u16::MAX));
        // The next removal would bring them back to the first widget's: the slot is retired.
        ui.remove_children(column);
        let next = ui.add(column, Kind::Button("Next".into()));
        assert_ne!(
            next.index(),
            first.index(),
            "a retired slot holds no widget again"
        );
        assert_eq!(widget_of(&ui, cached), None);
        ui.layout();
        let click = ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: cached,
            data: None,
        };
        assert_eq!(ui.do_action(&click), None);
        assert_eq!(widget_of(&ui, node_id(&ui, next)), Some(next));
    }

    #[test]
    fn requests_from_assistive_technologies_are_bounded() {
        let mut ui = Ui::new("Requests", Theme::default(), false);
        let label = ui.add(Ui::ROOT, Kind::Label("Label".into()));
        let button = ui.add(Ui::ROOT, Kind::Button("Button".into()));
        let field = ui.field(Ui::ROOT, "Field", "");
        ui.layout();
        let request = |target_node, action, data| ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node,
            data,
        };

        // A widget that takes no focus, or a node that does not exist, leaves the focus alone.
        ui.set_focus(Some(button));
        let text = node_id(&ui, label);
        assert_eq!(ui.do_action(&request(text, Action::Click, None)), None);
        assert_eq!(ui.do_action(&request(text, Action::Focus, None)), None);
        let none = NodeId((1 << WIDGET_BITS) - 1);
        assert_eq!(ui.do_action(&request(none, Action::Click, None)), None);
        assert_eq!(ui.focus(), Some(button));

        // A value set from outside loses its control characters and its excess length.
        let value = format!("a\nb\u{7}\u{202E}{}", "x".repeat(2 * Ui::FIELD_MAX_CHARS));
        let set = request(
            node_id(&ui, field),
            Action::SetValue,
            Some(ActionData::Value(value.into())),
        );
        assert_eq!(ui.do_action(&set), Some(Event::Edited(field)));
        let text = ui.field_text(field).unwrap_or_default();
        assert!(text.starts_with("abx"), "{text:.8}");
        assert_eq!(text.chars().count(), Ui::FIELD_MAX_CHARS);
        assert!(crate::render::render(&mut ui, 1.0).is_ok());
    }

    #[test]
    fn the_title_bar_reads_as_gtks() {
        let mut ui = chooser::build(&athanor_i18n::Catalog::empty(), false).ui;
        ui.add_title_bar();
        ui.layout();
        let update = tree_update(&ui, 1.0);
        let bar = ui.widget(Ui::ROOT).children[0];
        let parts: Vec<_> = ui
            .widget(bar)
            .children
            .iter()
            .filter_map(|&id| update.nodes.iter().find(|(n, _)| *n == node_id(&ui, id)))
            .map(|(_, node)| node)
            .collect();
        let read: Vec<_> = parts
            .iter()
            .map(|n| (n.role(), n.label().or(n.value()).unwrap_or_default()))
            .collect();
        assert_eq!(
            read,
            [
                (Role::Label, "Layout"),
                (Role::Button, "Minimize"),
                (Role::Button, "Close")
            ]
        );
        assert!(parts[1..].iter().all(|n| n.supports_action(Action::Click)));
        // GTK 4.24 describes the two buttons, and a reference of the rig holds both.
        let described: Vec<_> = parts[1..].iter().map(|n| n.description()).collect();
        assert_eq!(
            described,
            [Some("Minimize the window"), Some("Close the window")]
        );

        // In the application's language, set before the title bar is added or after.
        ui.set_control_names(crate::ControlNames {
            minimize: "Minimizza".into(),
            minimize_description: "Minimizza la finestra".into(),
            close: "Chiudi".into(),
            close_description: "Chiudi la finestra".into(),
            ..Default::default()
        });
        let update = tree_update(&ui, 1.0);
        let read: Vec<_> = ui.widget(bar).children[1..]
            .iter()
            .filter_map(|&id| update.nodes.iter().find(|(n, _)| *n == node_id(&ui, id)))
            .map(|(_, node)| (node.label(), node.description()))
            .collect();
        assert_eq!(
            read,
            [
                (Some("Minimizza"), Some("Minimizza la finestra")),
                (Some("Chiudi"), Some("Chiudi la finestra")),
            ]
        );
    }

    #[test]
    fn a_field_reports_its_committed_text() {
        let mut ui = Ui::new("Field", Theme::default(), false);
        let field = ui.field(Ui::ROOT, "Name", "");
        ui.set_focus(Some(field));
        let run = |ui: &Ui| {
            let update = tree_update(ui, 1.0);
            let value = |id| {
                update
                    .nodes
                    .iter()
                    .find(|(n, _)| *n == id)
                    .and_then(|(_, node)| node.value().map(str::to_owned))
            };
            (value(node_id(ui, field)), value(text_run_id(ui, field, 0)))
        };

        // A preedit is not text yet; the commit is.
        ui.compose("ni", Some((2, 2)));
        assert_eq!(run(&ui), (Some(String::new()), Some(String::new())));
        ui.commit("你");
        assert_eq!(run(&ui), (Some("你".into()), Some("你".into())));
        let update = tree_update(&ui, 1.0);
        let lengths = update
            .nodes
            .iter()
            .find(|(n, _)| *n == text_run_id(&ui, field, 0))
            .map(|(_, node)| node.character_lengths().to_vec());
        assert_eq!(lengths, Some(vec![3]));
    }

    #[test]
    fn a_menus_checks_radios_and_submenus_read_as_gtks_model_buttons() {
        use accesskit::HasPopup;
        let mut ui = Ui::new("Menu", Theme::default(), false);
        let menu = ui.add(Ui::ROOT, Kind::Menu);
        let check = ui.menu_check(menu, "Mute", true);
        let radio = ui.menu_radio(menu, "Low", false);
        let (item, page) = ui.submenu(menu, "More");
        ui.layout();
        let read = |ui: &Ui, id: WidgetId| {
            let n = node(ui, id, 1.0);
            (
                n.role(),
                n.label().map(str::to_owned),
                n.toggled(),
                n.is_expanded(),
            )
        };
        assert_eq!(
            read(&ui, check),
            (
                Role::MenuItemCheckBox,
                Some("Mute".into()),
                Some(Toggled::True),
                None
            )
        );
        assert_eq!(
            read(&ui, radio),
            (
                Role::MenuItemRadio,
                Some("Low".into()),
                Some(Toggled::False),
                None
            )
        );
        assert_eq!(
            read(&ui, item),
            (Role::MenuItem, Some("More".into()), None, Some(false))
        );
        assert_eq!(node(&ui, item, 1.0).has_popup(), Some(HasPopup::Menu));
        assert_eq!(ui.activate(item), None);
        let title = ui.widget(page).children[0];
        assert_eq!(read(&ui, item).3, Some(true));
        assert_eq!(
            read(&ui, title),
            (Role::MenuItem, Some("More".into()), None, Some(true))
        );
    }

    #[test]
    fn a_menu_its_button_and_a_tooltip_read_as_gtks() {
        use accesskit::HasPopup;
        let mut ui = Ui::new("Dock", Theme::default(), false);
        let app = ui.add(Ui::ROOT, Kind::Button("Files".into()));
        ui.set_has_popup(app, true);
        ui.set_tooltip(app, Some("Files"));
        ui.set_description(app, Some("Running"));
        ui.layout();
        let read = |ui: &Ui, id: WidgetId| node(ui, id, 1.0);
        let button = read(&ui, app);
        assert_eq!(button.has_popup(), Some(HasPopup::Menu));
        assert_eq!(button.is_expanded(), Some(false));
        assert_eq!(button.description(), Some("Running"));
        ui.set_expanded(app, true);
        assert_eq!(read(&ui, app).is_expanded(), Some(true));

        let mut menu = Ui::new("Files", Theme::default(), false);
        let list = menu.add(Ui::ROOT, Kind::Menu);
        let item = menu.add(list, Kind::MenuItem("New Window".into()));
        let line = menu.add(list, Kind::Separator);
        menu.layout();
        assert_eq!(read(&menu, list).role(), Role::Menu);
        let item = read(&menu, item);
        assert_eq!(
            (item.role(), item.label()),
            (Role::MenuItem, Some("New Window"))
        );
        assert!(item.supports_action(Action::Click) && item.supports_action(Action::Focus));
        // AccessKit's splitter is AT-SPI's separator.
        assert_eq!(read(&menu, line).role(), Role::Splitter);
        assert_eq!(
            missing(&menu, &tree_update(&menu, 1.0)),
            Vec::<WidgetId>::new()
        );

        let mut tip = Ui::new("Files", Theme::default(), false);
        let text = tip.add(Ui::ROOT, Kind::Tooltip("Files".into()));
        tip.layout();
        let text = read(&tip, text);
        assert_eq!((text.role(), text.label()), (Role::Tooltip, Some("Files")));
    }

    #[test]
    fn a_slider_reads_as_gtks_and_obeys_assistive_technologies() {
        let mut ui = Ui::new("Values", Theme::default(), false);
        let id = ui
            .slider(Ui::ROOT, "Level", 0.0, 10.0, 3.0, 9.0)
            .unwrap_or(Ui::ROOT);
        ui.layout();
        let update = tree_update(&ui, 1.0);
        let n = &update.nodes[id.index()].1;
        assert_eq!((n.role(), n.label()), (Role::Slider, Some("Level")));
        assert_eq!(n.orientation(), Some(Orientation::Horizontal));
        assert_eq!(
            (
                n.numeric_value(),
                n.min_numeric_value(),
                n.max_numeric_value(),
                n.numeric_value_step()
            ),
            (Some(9.0), Some(0.0), Some(10.0), Some(3.0))
        );
        for action in [
            Action::Increment,
            Action::Decrement,
            Action::SetValue,
            Action::Focus,
        ] {
            assert!(n.supports_action(action), "{action:?}");
        }
        assert_eq!(missing(&ui, &update), Vec::<WidgetId>::new());

        let target_node = node_id(&ui, id);
        let request = |action, data| ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node,
            data,
        };
        let changed = Some(Event::Changed(id));
        assert_eq!(ui.do_action(&request(Action::Increment, None)), changed);
        assert_eq!(ui.value(id), Some(10.0));
        assert_eq!(ui.do_action(&request(Action::Increment, None)), None);
        assert_eq!(ui.do_action(&request(Action::Decrement, None)), changed);
        assert_eq!(ui.value(id), Some(9.0));
        let set = |v| request(Action::SetValue, Some(ActionData::NumericValue(v)));
        assert_eq!(ui.do_action(&set(1.4)), changed);
        assert_eq!(ui.value(id), Some(0.0));
        assert_eq!(ui.do_action(&set(99.0)), changed);
        assert_eq!(ui.value(id), Some(10.0));
        assert_eq!(ui.do_action(&set(f64::NAN)), None);
        assert_eq!(ui.value(id), Some(10.0));
        // The text form of SetValue is for a field.
        let text = request(Action::SetValue, Some(ActionData::Value("3".into())));
        assert_eq!(ui.do_action(&text), None);
        assert_eq!(ui.value(id), Some(10.0));
    }

    /// A time entry (doc_settings.md SL6) reaches AT-SPI as the GTK twin's: a panel named by its
    /// label, two spin buttons with their values and ranges, and on 12 hours a push button that
    /// says AM or PM; an assistive technology steps and sets a field.
    #[test]
    fn a_time_entry_reads_as_spin_buttons_and_obeys_assistive_technologies() {
        use accesskit::ActionHandler;
        use accesskit_atspi_common::{
            Adapter, AdapterCallback, AppContext, Event as AtspiEvent, FullNodeId, InterfaceSet,
            PlatformNode, Role as AtspiRole, WindowBounds,
        };
        struct NoCallback;
        impl AdapterCallback for NoCallback {
            fn register_interfaces(&self, _: &Adapter, _: FullNodeId, _: InterfaceSet) {}
            fn unregister_interfaces(&self, _: &Adapter, _: FullNodeId, _: InterfaceSet) {}
            fn emit_event(&self, _: &Adapter, _: AtspiEvent) {}
        }
        struct NoActions;
        impl ActionHandler for NoActions {
            fn do_action(&mut self, _: ActionRequest) {}
        }
        fn find(node: &PlatformNode, name: &str) -> Option<PlatformNode> {
            if node.name().ok()? == name {
                return Some(node.clone());
            }
            (0..node.child_count().ok()?).find_map(|i| {
                let child = node.relative(node.child_at_index(usize::try_from(i).ok()?).ok()??);
                find(&child, name)
            })
        }
        // Role, value, minimum and maximum of the node named `name`, as AT-SPI reads them.
        let read = |ui: &Ui, name: &str| {
            let adapter = Adapter::new(
                &AppContext::new(None),
                NoCallback,
                tree_update(ui, 1.0),
                true,
                WindowBounds::default(),
                NoActions,
            );
            let root = adapter.platform_node(adapter.root_id());
            let node = find(&root, name).expect("the node reaches AT-SPI");
            let role = node.role().expect("a role");
            let range = (role == AtspiRole::SpinButton).then(|| {
                let value = |v: accesskit_atspi_common::Result<f64>| v.expect("a value");
                (
                    value(node.current_value()),
                    value(node.minimum_value()),
                    value(node.maximum_value()),
                )
            });
            (role, range)
        };
        let text = crate::TimeText {
            label: "Start".into(),
            hours: "Hours".into(),
            minutes: "Minutes".into(),
            am: "AM".into(),
            pm: "PM".into(),
        };
        // The text of the node named `name`, which Orca speaks for a spin button over its value.
        let shown = |ui: &Ui, name: &str| {
            let adapter = Adapter::new(
                &AppContext::new(None),
                NoCallback,
                tree_update(ui, 1.0),
                true,
                WindowBounds::default(),
                NoActions,
            );
            let root = adapter.platform_node(adapter.root_id());
            let node = find(&root, name).expect("the node reaches AT-SPI");
            node.text(0, -1).expect("the Text interface")
        };
        let mut ui = Ui::new("Schedule", Theme::default(), false);
        let id = ui.time_entry(
            Ui::ROOT,
            &text,
            true,
            crate::Time {
                hour: 19,
                minute: 59,
            },
        );
        ui.layout();
        assert_eq!(read(&ui, "Start"), (AtspiRole::Panel, None));
        assert_eq!(
            read(&ui, "Hours"),
            (AtspiRole::SpinButton, Some((7.0, 1.0, 12.0)))
        );
        assert_eq!(
            read(&ui, "Minutes"),
            (AtspiRole::SpinButton, Some((59.0, 0.0, 59.0)))
        );
        assert_eq!(read(&ui, "PM").0, AtspiRole::Button);
        assert_eq!(shown(&ui, "Hours"), "7");
        assert_eq!(missing(&ui, &tree_update(&ui, 1.0)), Vec::<WidgetId>::new());
        ui.set_twelve_hour(id, false);
        ui.set_time(id, crate::Time { hour: 7, minute: 5 });
        ui.layout();
        assert_eq!(
            read(&ui, "Hours"),
            (AtspiRole::SpinButton, Some((7.0, 0.0, 23.0)))
        );
        assert_eq!(
            (shown(&ui, "Hours"), shown(&ui, "Minutes")),
            ("07".into(), "05".into())
        );
        ui.set_time(
            id,
            crate::Time {
                hour: 19,
                minute: 59,
            },
        );
        ui.layout();

        // The hours, the colon, the minutes, then AM/PM.
        let minutes = ui.widget(id).children[2];
        assert!(matches!(ui.widget(minutes).kind, Kind::TimeField(_)));
        let target_node = node_id(&ui, minutes);
        let request = |action, data| ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node,
            data,
        };
        let changed = Some(Event::Changed(id));
        assert_eq!(ui.do_action(&request(Action::Increment, None)), changed);
        assert_eq!(
            ui.time(id),
            Some(crate::Time {
                hour: 19,
                minute: 0
            }),
            "wraps, no carry"
        );
        assert_eq!(ui.do_action(&request(Action::Decrement, None)), changed);
        assert_eq!(
            ui.time(id),
            Some(crate::Time {
                hour: 19,
                minute: 59
            })
        );
        let set = |v| request(Action::SetValue, Some(ActionData::NumericValue(v)));
        assert_eq!(ui.do_action(&set(30.0)), changed);
        assert_eq!(
            ui.time(id),
            Some(crate::Time {
                hour: 19,
                minute: 30
            })
        );
        for refused in [60.0, -1.0, 2.5, f64::NAN] {
            assert_eq!(ui.do_action(&set(refused)), None, "{refused}");
        }
        assert_eq!(
            ui.time(id),
            Some(crate::Time {
                hour: 19,
                minute: 30
            })
        );
    }

    #[test]
    fn a_level_reads_as_gtks_and_takes_no_action() {
        let mut ui = Ui::new("Values", Theme::default(), false);
        let id = ui
            .level(Ui::ROOT, "Volume", 120.0, 100.0, 150.0)
            .unwrap_or(Ui::ROOT);
        ui.layout();
        let update = tree_update(&ui, 1.0);
        let n = &update.nodes[id.index()].1;
        assert_eq!((n.role(), n.label()), (Role::Meter, Some("Volume")));
        assert_eq!(
            (
                n.numeric_value(),
                n.min_numeric_value(),
                n.max_numeric_value()
            ),
            (Some(120.0), Some(0.0), Some(150.0))
        );
        for action in [
            Action::Increment,
            Action::Decrement,
            Action::SetValue,
            Action::Focus,
            Action::Click,
        ] {
            assert!(!n.supports_action(action), "{action:?}");
            let request = ActionRequest {
                action,
                target_tree: TreeId::ROOT,
                target_node: node_id(&ui, id),
                data: Some(ActionData::NumericValue(10.0)),
            };
            assert_eq!(ui.do_action(&request), None, "{action:?}");
            assert_eq!(ui.value(id), Some(120.0), "{action:?}");
        }
        assert_eq!(missing(&ui, &update), Vec::<WidgetId>::new());
    }

    #[test]
    fn every_row_is_selectable_before_the_first_selection() {
        let mut ui = Ui::new("Lists", Theme::default(), false);
        let list = ui.list(Ui::ROOT, "Fruit");
        let rows = [ui.list_row(list, "Apple"), ui.list_row(list, "Pear")];
        ui.layout();
        assert_eq!(ui.selected(list), None);
        let update = tree_update(&ui, 1.0);
        for row in rows {
            // GTK's rows carry the selectable state, unselected, before any row is chosen.
            assert_eq!(update.nodes[row.index()].1.is_selected(), Some(false));
        }
    }

    #[test]
    fn a_list_in_a_scroll_reads_as_gtks() {
        let mut ui = Ui::new("Lists", Theme::default(), false);
        let scroll = ui.scroll(Ui::ROOT, 100.0);
        let list = ui.list(scroll, "Fruit");
        let rows: Vec<WidgetId> = ["Apple", "Pear", "Plum", "Fig", "Lime", "Kiwi"]
            .iter()
            .map(|name| ui.list_row(list, name))
            .collect();
        ui.layout();
        assert_eq!(ui.activate(rows[1]), Some(Event::Selected(rows[1])));
        ui.key(crate::Key::End);
        let update = tree_update(&ui, 1.0);
        let n = |id: WidgetId| &update.nodes[id.index()].1;
        assert_eq!(
            (n(list).role(), n(list).label()),
            (Role::ListBox, Some("Fruit"))
        );
        assert!(n(list).supports_action(Action::Focus), "as GTK's");
        assert_eq!(
            n(list).children(),
            rows.iter().map(|&r| node_id(&ui, r)).collect::<Vec<_>>()
        );
        // Each row holds its text as a label, as GTK's rows hold a GtkLabel.
        assert_eq!(n(rows[0]).children(), [row_label_id(&ui, rows[0])]);
        let label = update
            .nodes
            .iter()
            .find(|(id, _)| *id == row_label_id(&ui, rows[0]))
            .map(|(_, node)| (node.role(), node.value()));
        assert_eq!(label, Some((Role::Label, Some("Apple"))));
        let read = |id: WidgetId| (n(id).role(), n(id).label(), n(id).is_selected());
        assert_eq!(
            read(rows[0]),
            (Role::ListBoxOption, Some("Apple"), Some(false))
        );
        assert_eq!(
            read(rows[5]),
            (Role::ListBoxOption, Some("Kiwi"), Some(true))
        );
        assert!(
            n(rows[0]).supports_action(Action::Click) && n(rows[0]).supports_action(Action::Focus)
        );
        assert_eq!(
            update.focus,
            node_id(&ui, rows[5]),
            "the focus is the selected row"
        );

        // The scroll says how far it is scrolled; the rows above its viewport stay in the tree.
        let content: f32 = rows.iter().map(|&r| ui.widget(r).rect.h).sum();
        let offset = f64::from(content - 100.0);
        assert_eq!(n(scroll).role(), Role::ScrollView);
        assert!(
            n(scroll).clips_children(),
            "a hit test finds no row out of view"
        );
        let scrolled = (
            n(scroll).scroll_y(),
            n(scroll).scroll_y_min(),
            n(scroll).scroll_y_max(),
        );
        assert_eq!(scrolled, (Some(offset), Some(0.0), Some(offset)));
        assert!(ui.widget(rows[0]).rect.bottom() < ui.widget(scroll).rect.y);
        assert!(update
            .nodes
            .iter()
            .any(|(id, _)| *id == node_id(&ui, rows[0])));
        assert_eq!(missing(&ui, &update), Vec::<WidgetId>::new());

        let request = |ui: &Ui, target: WidgetId, action| ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node: node_id(ui, target),
            data: None,
        };
        assert_eq!(
            ui.do_action(&request(&ui, rows[0], Action::Click)),
            Some(Event::Selected(rows[0]))
        );
        assert_eq!(ui.selected(list), Some(rows[0]));
        assert_eq!(ui.do_action(&request(&ui, rows[3], Action::Focus)), None);
        assert_eq!(
            (ui.focus(), ui.selected(list)),
            (Some(rows[3]), Some(rows[0]))
        );
        // The list's focus goes to its stop, the selected row once the focus has left it.
        ui.set_focus(None);
        assert_eq!(ui.do_action(&request(&ui, list, Action::Focus)), None);
        assert_eq!(ui.focus(), Some(rows[0]));
    }

    #[test]
    fn a_row_named_apart_from_its_text_still_shows_its_text() {
        let mut ui = Ui::new("Accounts", Theme::default(), false);
        let list = ui.list(Ui::ROOT, "Accounts");
        let row = ui.list_row(list, "Ada Lovelace");
        ui.set_accessible_name(row, Some("Ada Lovelace, ada"));
        ui.layout();
        let update = tree_update(&ui, 1.0);
        fn label(update: &TreeUpdate, id: NodeId) -> Option<(Role, Option<&str>, Option<&str>)> {
            let found = update.nodes.iter().find(|(n, _)| *n == id);
            found.map(|(_, node)| (node.role(), node.label(), node.value()))
        }
        assert_eq!(
            label(&update, node_id(&ui, row)),
            Some((Role::ListBoxOption, Some("Ada Lovelace, ada"), None))
        );
        // The text it shows stays the label inside it, as GTK's row keeps its GtkLabel.
        assert_eq!(
            label(&update, row_label_id(&ui, row)),
            Some((Role::Label, None, Some("Ada Lovelace")))
        );
        ui.set_accessible_name(row, None);
        let update = tree_update(&ui, 1.0);
        assert_eq!(
            label(&update, node_id(&ui, row)),
            Some((Role::ListBoxOption, Some("Ada Lovelace"), None))
        );
    }

    #[test]
    fn a_list_without_a_row_to_focus_is_not_focusable() {
        let mut ui = Ui::new("Lists", Theme::default(), false);
        let empty = ui.list(Ui::ROOT, "Empty");
        let list = ui.list(Ui::ROOT, "Off");
        let row = ui.list_row(list, "Row");
        ui.set_sensitive(row, false);
        ui.layout();
        let update = tree_update(&ui, 1.0);
        for id in [empty, list] {
            let node = &update.nodes[id.index()].1;
            assert!(!node.supports_action(Action::Focus), "{id:?}");
        }
    }

    fn descendants(ui: &Ui, id: WidgetId) -> Vec<WidgetId> {
        let mut out = Vec::new();
        for &c in &ui.widget(id).children {
            out.push(c);
            out.extend(descendants(ui, c));
        }
        out
    }

    #[test]
    fn a_text_area_reads_as_gtks_text_view() {
        let mut ui = Ui::new("Text", Theme::default(), false);
        let area = ui.text_area(Ui::ROOT, "Notes", "", 4);
        let field = ui.field(Ui::ROOT, "Name", "one");
        ui.layout();
        // Two hard lines, the second longer than the field is wide.
        let long = "word ".repeat(30);
        ui.set_field_text(area, &format!("first\n{long}"));
        ui.layout();
        let update = tree_update(&ui, 1.0);
        let find = |id: NodeId| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);

        let node = find(node_id(&ui, area));
        assert_eq!(node.map(Node::role), Some(Role::MultilineTextInput));
        assert_eq!(node.and_then(Node::label), Some("Notes"));
        let value = format!("first\n{long}");
        assert_eq!(node.and_then(Node::value), Some(value.as_str()));

        // One run per line as it is seen, in order, their text the whole value.
        let runs: Vec<&Node> = (0..)
            .map_while(|n| find(text_run_id(&ui, area, n)))
            .collect();
        assert!(runs.len() > 2, "{} runs: the long line wraps", runs.len());
        assert_eq!(runs[0].value(), Some("first\n"));
        let joined: String = runs.iter().filter_map(|r| r.value()).collect();
        assert_eq!(joined, value);
        assert!(runs.iter().all(|r| r.role() == Role::TextRun));
        let children: Vec<NodeId> = (0..runs.len()).map(|n| text_run_id(&ui, area, n)).collect();
        assert_eq!(node.map(|n| n.children().to_vec()), Some(children));
        assert_eq!(
            text_run_id(&ui, area, 2),
            NodeId(node_id(&ui, area).0 | 3 << 40)
        );

        // A single-line field keeps its one run at `id | 1 << 40`.
        assert_eq!(
            text_run_id(&ui, field, 0),
            NodeId(node_id(&ui, field).0 | 1 << 40)
        );
        assert_eq!(
            find(text_run_id(&ui, field, 0)).and_then(Node::value),
            Some("one")
        );
        assert!(find(text_run_id(&ui, field, 1)).is_none());
    }

    #[test]
    fn a_fields_caret_is_its_text_selection() {
        // Orca reads the line of the caret, as AT-SPI's caret offset gives it: the end of a text
        // area's text, the start of a field's, as GTK's.
        let mut ui = Ui::new("Text", Theme::default(), false);
        let area = ui.text_area(Ui::ROOT, "Notes", "ab\ncd", 4);
        let field = ui.field(Ui::ROOT, "Name", "one");
        ui.layout();
        let update = tree_update(&ui, 1.0);
        let selection = |id| {
            let node = update.nodes.iter().find(|(n, _)| *n == node_id(&ui, id));
            node.and_then(|(_, n)| n.text_selection()).copied()
        };
        let at = |node, character_index| accesskit::TextPosition {
            node,
            character_index,
        };
        let caret = |position| accesskit::TextSelection {
            anchor: position,
            focus: position,
        };
        assert_eq!(
            selection(area),
            Some(caret(at(text_run_id(&ui, area, 1), 2)))
        );
        assert_eq!(
            selection(field),
            Some(caret(at(text_run_id(&ui, field, 0), 0)))
        );

        // On a line's start after a newline, the caret is on that line, not at the end of the
        // line before.
        ui.set_focus(Some(area));
        ui.key(crate::Key::Left);
        ui.key(crate::Key::Left);
        ui.layout();
        let update = tree_update(&ui, 1.0);
        let node = update.nodes.iter().find(|(n, _)| *n == node_id(&ui, area));
        let selection = node.and_then(|(_, n)| n.text_selection()).copied();
        assert_eq!(selection, Some(caret(at(text_run_id(&ui, area, 1), 0))));

        // After a final newline the caret is on the empty last line, which has a run of its own.
        ui.set_field_text(area, "ab\n");
        ui.layout();
        let update = tree_update(&ui, 1.0);
        let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
        let selection = find(node_id(&ui, area))
            .and_then(|n| n.text_selection())
            .copied();
        assert_eq!(selection, Some(caret(at(text_run_id(&ui, area, 1), 0))));
        assert_eq!(
            find(text_run_id(&ui, area, 1)).and_then(Node::value),
            Some("")
        );
    }

    #[test]
    fn a_field_opens_a_menu_whose_disabled_items_read_as_unavailable() {
        use accesskit::HasPopup;
        let mut ui = Ui::new("Text", Theme::default(), false);
        let field = ui.field(Ui::ROOT, "Name", "");
        let area = ui.text_area(Ui::ROOT, "Notes", "", 3);
        ui.layout();
        for id in [field, area] {
            let n = node(&ui, id, 1.0);
            assert_eq!(n.has_popup(), Some(HasPopup::Menu));
            // GTK's entry reads as neither collapsed nor expanded.
            assert_eq!(n.is_expanded(), None);
        }
        let (mut menu, items, _) = ui
            .field_menu(field, true)
            .expect("a field has a context menu");
        menu.layout();
        let (cut, paste) = (node(&menu, items[0].0, 1.0), node(&menu, items[2].0, 1.0));
        assert_eq!((cut.role(), cut.label()), (Role::MenuItem, Some("Cut")));
        assert!(cut.is_disabled());
        assert!(!cut.supports_action(Action::Focus));
        assert!(!paste.is_disabled());
        assert!(paste.supports_action(Action::Focus));
        // An assistive technology's click on a disabled item does nothing.
        let click = ActionRequest {
            action: Action::Click,
            target_tree: accesskit::TreeId::ROOT,
            target_node: node_id(&ui, items[0].0),
            data: None,
        };
        assert_eq!(menu.do_action(&click), None);
    }

    /// A trusted password field offers no SetValue, and refuses one sent anyway.
    #[test]
    fn trusted_password_refuses_set_value() {
        let mut ui = Ui::new("Lock", Theme::default(), false);
        let field = ui.trusted_password(Ui::ROOT, "Password");
        let plain = ui.password(Ui::ROOT, "Other");
        ui.layout();
        ui.set_focus(Some(field));
        ui.set_field_text(field, "pin");
        assert!(!node(&ui, field, 1.0).supports_action(Action::SetValue));
        assert!(node(&ui, plain, 1.0).supports_action(Action::SetValue));
        let set = |ui: &Ui, target| ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: node_id(ui, target),
            data: Some(ActionData::Value("guess".into())),
        };
        assert_eq!(ui.do_action(&set(&ui, field)), None);
        assert_eq!(ui.password_text(field), Some("pin"));
        assert_eq!(
            ui.do_action(&set(&ui, plain)),
            Some(crate::Event::Edited(plain))
        );
        assert_eq!(ui.password_text(plain), Some("guess"));
        // The application still clears it.
        ui.set_field_text(field, "");
        assert_eq!(ui.password_text(field), Some(""));
    }

    /// A typed field shows what is typed, offers no SetValue and refuses one sent anyway, which
    /// AT-SPI's SetTextContents sends too; the application still sets it (D40).
    #[test]
    fn a_typed_field_refuses_set_value() {
        let mut ui = Ui::new("Authentication", Theme::default(), false);
        let field = ui.typed_field(Ui::ROOT, "Answer");
        let plain = ui.field(Ui::ROOT, "Other", "");
        ui.layout();
        ui.set_focus(Some(field));
        ui.set_field_text(field, "123");
        assert!(ui.refuses_set_value(field) && !ui.refuses_set_value(plain));
        assert!(!node(&ui, field, 1.0).supports_action(Action::SetValue));
        assert!(node(&ui, plain, 1.0).supports_action(Action::SetValue));
        assert_eq!(node(&ui, field, 1.0).role(), Role::TextInput);
        let set = |ui: &Ui, target| ActionRequest {
            action: Action::SetValue,
            target_tree: accesskit::TreeId::ROOT,
            target_node: node_id(ui, target),
            data: Some(ActionData::Value("guess".into())),
        };
        assert_eq!(ui.do_action(&set(&ui, field)), None);
        assert_eq!(ui.field_text(field).as_deref(), Some("123"));
        assert_eq!(
            ui.do_action(&set(&ui, plain)),
            Some(crate::Event::Edited(plain))
        );
        assert_eq!(ui.field_text(plain).as_deref(), Some("guess"));
    }

    /// A trusted field holds its eye as an image inside it, as GTK's PasswordEntry its peek
    /// icon, and its Caps Lock warning while it shows; its value stays its masks while its
    /// characters show, and its placeholder is read as one.
    #[test]
    fn a_trusted_field_reads_its_aids_as_images_inside_it() {
        let mut ui = Ui::new("Lock", Theme::default(), false);
        let field = ui.trusted_password(Ui::ROOT, "Password");
        ui.set_placeholder(field, "Password");
        ui.layout();
        ui.set_focus(Some(field));
        ui.key(crate::Key::Text("pin".into()));
        let named = |ui: &Ui| -> Vec<(NodeId, Role, Option<String>)> {
            aids(ui, field, 1.0)
                .into_iter()
                .map(|(id, n)| (id, n.role(), n.label().map(str::to_owned)))
                .collect()
        };
        let eye = (
            aid_id(&ui, field, 0),
            Role::Button,
            Some("Show Text".to_owned()),
        );
        assert_eq!(named(&ui), [eye]);
        let n = node(&ui, field, 1.0);
        assert!(n.children().contains(&aid_id(&ui, field, 0)));
        assert_eq!(n.placeholder(), Some("Password"));
        assert!(tree_update(&ui, 1.0)
            .nodes
            .iter()
            .any(|(id, _)| *id == aid_id(&ui, field, 0)));
        let toggled = |ui: &Ui| aids(ui, field, 1.0)[0].1.toggled();
        assert_eq!(toggled(&ui), Some(Toggled::False));
        ui.set_peek(field, true);
        assert_eq!(named(&ui)[0].2.as_deref(), Some("Hide Text"));
        assert_eq!(toggled(&ui), Some(Toggled::True));
        assert_eq!(
            node(&ui, field, 1.0).value(),
            Some("\u{25CF}".repeat(3).as_str())
        );
        ui.set_caps_lock(true, true);
        let names: Vec<_> = named(&ui).into_iter().map(|(_, _, name)| name).collect();
        assert_eq!(
            names,
            [Some("Hide Text".into()), Some("Caps Lock is on".into())]
        );
        assert!(node(&ui, field, 1.0)
            .children()
            .contains(&aid_id(&ui, field, 1)));
        // A plain field has none.
        let plain = ui.password(Ui::ROOT, "Other");
        ui.layout();
        assert!(aids(&ui, plain, 1.0).is_empty());
    }

    #[test]
    fn the_aids_read_the_names_the_application_sets() {
        let mut ui = Ui::new("Lock", Theme::default(), false);
        let field = ui.trusted_password(Ui::ROOT, "Password");
        ui.layout();
        ui.set_focus(Some(field));
        ui.set_field_aid_names(crate::FieldAidNames {
            show: "Mostra il testo".into(),
            hide: "Nascondi il testo".into(),
            caps_lock: "Bloc Maiusc attivo".into(),
            show_item: "Mostra testo".into(),
        });
        ui.set_caps_lock(true, true);
        let names = |ui: &Ui| -> Vec<Option<String>> {
            let aids = aids(ui, field, 1.0).into_iter();
            aids.map(|(_, n)| n.label().map(str::to_owned)).collect()
        };
        let name = |text: &str| Some(text.to_owned());
        assert_eq!(
            names(&ui),
            [name("Mostra il testo"), name("Bloc Maiusc attivo")]
        );
        ui.key(crate::Key::Text("pin".into()));
        ui.set_peek(field, true);
        assert_eq!(names(&ui)[0], name("Nascondi il testo"));
    }

    #[test]
    fn the_eye_of_a_trusted_field_is_a_toggle_button_its_click_shows_and_hides() {
        let mut ui = Ui::new("Lock", Theme::default(), false);
        let field = ui.trusted_password(Ui::ROOT, "Password");
        ui.layout();
        ui.set_focus(Some(field));
        ui.key(crate::Key::Text("pin".into()));
        let click = |node| ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: node,
            data: None,
        };
        let eye = &aids(&ui, field, 1.0)[0].1;
        assert!(eye.supports_action(Action::Click));
        assert!(
            !eye.supports_action(Action::Focus),
            "no stop of the Tab key, as GTK's"
        );
        assert_eq!(ui.do_action(&click(aid_id(&ui, field, 0))), None);
        assert!(ui.is_peeking(field), "the click showed the characters");
        ui.do_action(&click(aid_id(&ui, field, 0)));
        assert!(!ui.is_peeking(field), "a second hid them");
        // Not the Caps Lock warning, nor another action.
        ui.set_caps_lock(true, true);
        ui.do_action(&click(aid_id(&ui, field, 1)));
        let focus = ActionRequest {
            action: Action::Focus,
            ..click(aid_id(&ui, field, 0))
        };
        ui.do_action(&focus);
        assert!(!ui.is_peeking(field));
        // Nor the eye of a field that is not sensitive.
        ui.set_sensitive(field, false);
        ui.do_action(&click(aid_id(&ui, field, 0)));
        assert!(!ui.is_peeking(field));
    }

    #[test]
    fn an_insensitive_widget_and_its_children_read_as_unavailable_and_refuse_every_action() {
        let mut ui = Ui::new("Test", Theme::default(), false);
        let group = ui.add(Ui::ROOT, Kind::Group("Group".into()));
        let button = ui.add(group, Kind::Button("Button".into()));
        let field = ui.field(group, "Name", "a");
        let slider = ui
            .slider(group, "Volume", 0.0, 10.0, 1.0, 5.0)
            .expect("a valid range");
        ui.layout();
        ui.set_sensitive(group, false);
        for id in [group, button, field, slider] {
            let n = node(&ui, id, 1.0);
            assert!(n.is_disabled(), "{id:?} reads as unavailable");
            assert!(!n.supports_action(Action::Focus), "{id:?} offers no focus");
        }
        let [button_node, field_node, slider_node] =
            [button, field, slider].map(|id| node_id(&ui, id));
        let request = |action, target_node, data| ActionRequest {
            action,
            target_tree: accesskit::TreeId::ROOT,
            target_node,
            data,
        };
        assert_eq!(
            ui.do_action(&request(Action::Click, button_node, None)),
            None
        );
        assert_eq!(
            ui.do_action(&request(Action::Focus, button_node, None)),
            None
        );
        assert_eq!(ui.focus(), None);
        assert_eq!(
            ui.do_action(&request(Action::Increment, slider_node, None)),
            None
        );
        let text = Some(ActionData::Value("b".into()));
        assert_eq!(
            ui.do_action(&request(Action::SetValue, field_node, text)),
            None
        );
        assert_eq!(
            (ui.value(slider), ui.field_text(field).as_deref()),
            (Some(5.0), Some("a"))
        );

        ui.set_sensitive(group, true);
        assert!(!node(&ui, button, 1.0).is_disabled());
        assert!(node(&ui, button, 1.0).supports_action(Action::Focus));
        let click = request(Action::Click, button_node, None);
        assert_eq!(ui.do_action(&click), Some(Event::Clicked(button)));
    }

    #[test]
    fn a_selection_made_with_shift_and_an_arrow_is_the_fields_text_selection() {
        let mut ui = Ui::new("Text", Theme::default(), false);
        let field = ui.field(Ui::ROOT, "Name", "");
        ui.layout();
        ui.set_focus(Some(field));
        ui.commit("abc");
        let selection = |ui: &mut Ui| {
            ui.layout();
            let s = node(ui, field, 1.0).text_selection().copied()?;
            let at = |p: TextPosition| (p.node, p.character_index);
            Some((at(s.anchor), at(s.focus)))
        };
        let run = text_run_id(&ui, field, 0);
        assert_eq!(selection(&mut ui), Some(((run, 3), (run, 3))));
        ui.key(crate::Key::SelectLeft);
        ui.key(crate::Key::SelectLeft);
        assert_eq!(selection(&mut ui), Some(((run, 3), (run, 1))));
        ui.key(crate::Key::SelectRight);
        assert_eq!(selection(&mut ui), Some(((run, 3), (run, 2))));
    }

    /// A password field reaches AT-SPI as GTK's PasswordEntry does, password text, and nothing
    /// AT-SPI reads or hears of it, its name, its text, its value or the events of its edits,
    /// holds a character of what was typed (doc_accessibility.md, AX4).
    #[test]
    fn a_password_field_gives_at_spi_no_character_of_its_text() {
        use accesskit::{ActionHandler, ActionRequest};
        use accesskit_atspi_common::{
            Adapter, AdapterCallback, AppContext, Event, FullNodeId, Granularity, InterfaceSet,
            Role as AtspiRole, WindowBounds,
        };
        type Events = std::sync::Arc<std::sync::Mutex<Vec<String>>>;
        struct Recorder(Events);
        impl AdapterCallback for Recorder {
            fn register_interfaces(&self, _: &Adapter, _: FullNodeId, _: InterfaceSet) {}
            fn unregister_interfaces(&self, _: &Adapter, _: FullNodeId, _: InterfaceSet) {}
            fn emit_event(&self, _: &Adapter, event: Event) {
                let mut events = self.0.lock().expect("not poisoned");
                events.push(format!("{event:?}"));
            }
        }
        struct NoActions;
        impl ActionHandler for NoActions {
            fn do_action(&mut self, _: ActionRequest) {}
        }
        // Characters no name, number or debug text of the tree holds, so any found leaked.
        const SECRET: &str = "ŽƷ¶ŧ€";
        let mut ui = Ui::new("Wi-Fi", Theme::default(), false);
        let field = ui.password(Ui::ROOT, "Password");
        ui.layout();
        ui.set_focus(Some(field));
        let events = Events::default();
        let mut adapter = Adapter::new(
            &AppContext::new(None),
            Recorder(events.clone()),
            tree_update(&ui, 1.0),
            true,
            WindowBounds::default(),
            NoActions,
        );
        ui.commit("ŽƷ");
        adapter.update(tree_update(&ui, 1.0));
        ui.commit("¶ŧx");
        adapter.update(tree_update(&ui, 1.0));
        ui.key(crate::widget::Key::Backspace);
        adapter.update(tree_update(&ui, 1.0));
        ui.commit("€");
        adapter.update(tree_update(&ui, 1.0));
        assert_eq!(ui.password_text(field), Some(SECRET));

        let root = adapter.platform_node(adapter.root_id());
        let node = (0..root.child_count().expect("children"))
            .filter_map(|i| root.child_at_index(usize::try_from(i).ok()?).ok()?)
            .map(|child| root.relative(child))
            .find(|child| child.name().ok().as_deref() == Some("Password"))
            .expect("the field reaches AT-SPI");
        assert_eq!(node.role().expect("a role"), AtspiRole::PasswordText);
        assert_eq!(node.character_count().expect("a text"), 5);
        let text = node.text(0, -1).expect("a text");
        assert_eq!(text, "●●●●●");
        let values: Vec<String> = tree_update(&ui, 1.0)
            .nodes
            .iter()
            .filter_map(|(_, node)| node.value().map(str::to_owned))
            .collect();
        assert!(values.contains(&text), "the field's value is its masks");
        // What Orca reads character by character, word by word and line by line
        // (doc_accessibility.md, AX4), and every node's label and description.
        let mut strings = Vec::new();
        for granularity in [Granularity::Char, Granularity::Word, Granularity::Line] {
            for offset in 0..5 {
                let (said, ..) = node
                    .string_at_offset(offset, granularity)
                    .expect("a string");
                strings.push(said);
            }
        }
        assert!(
            strings.iter().any(|said| said == "●"),
            "a character is a mask"
        );
        let labels: Vec<String> = tree_update(&ui, 1.0)
            .nodes
            .iter()
            .flat_map(|(_, node)| [node.label(), node.description()])
            .flatten()
            .map(str::to_owned)
            .collect();
        assert!(labels.iter().any(|label| label == "Password"), "{labels:?}");

        let events = events.lock().expect("not poisoned");
        assert!(!events.is_empty(), "the edits are heard");
        let heard = [node.name().expect("a name"), text]
            .into_iter()
            .chain(values)
            .chain(strings)
            .chain(labels)
            .chain(events.iter().cloned());
        for said in heard {
            let leaked: Vec<char> = SECRET.chars().filter(|&c| said.contains(c)).collect();
            assert!(leaked.is_empty(), "{leaked:?} reached AT-SPI in {said:?}");
        }
    }

    /// Through the AT-SPI bridge itself: a menu button reads as expandable, and expanded while
    /// its menu is open, and both it and a field as opening a popup, as GTK's do and W3C
    /// Core-AAM 1.2 maps `aria-expanded` and `aria-haspopup` (#638; the patch of
    /// `vendor/accesskit_atspi_common`). Neither says collapsed: Orca reads an expandable that is
    /// not expanded as collapsed.
    #[test]
    fn a_menu_button_and_a_field_reach_at_spi_with_their_popup_states() {
        use accesskit::{ActionHandler, ActionRequest};
        use accesskit_atspi_common::{
            Adapter, AdapterCallback, AppContext, Event, FullNodeId, InterfaceSet, PlatformNode,
            State, WindowBounds,
        };
        struct NoCallback;
        impl AdapterCallback for NoCallback {
            fn register_interfaces(&self, _: &Adapter, _: FullNodeId, _: InterfaceSet) {}
            fn unregister_interfaces(&self, _: &Adapter, _: FullNodeId, _: InterfaceSet) {}
            fn emit_event(&self, _: &Adapter, _: Event) {}
        }
        struct NoActions;
        impl ActionHandler for NoActions {
            fn do_action(&mut self, _: ActionRequest) {}
        }
        fn find(node: &PlatformNode, name: &str) -> Option<PlatformNode> {
            if node.name().ok()? == name {
                return Some(node.clone());
            }
            (0..node.child_count().ok()?).find_map(|i| {
                let child = node.relative(node.child_at_index(usize::try_from(i).ok()?).ok()??);
                find(&child, name)
            })
        }
        let states = |ui: &Ui, name: &str| {
            let adapter = Adapter::new(
                &AppContext::new(None),
                NoCallback,
                tree_update(ui, 1.0),
                true,
                WindowBounds::default(),
                NoActions,
            );
            let root = adapter.platform_node(adapter.root_id());
            let node = find(&root, name).expect("the node reaches AT-SPI");
            [
                State::Expandable,
                State::Expanded,
                State::Collapsed,
                State::HasPopup,
            ]
            .map(|s| node.state().contains(s))
        };
        let mut ui = Ui::new("Dock", Theme::default(), false);
        let app = ui.add(Ui::ROOT, Kind::Button("Files".into()));
        ui.set_has_popup(app, true);
        ui.field(Ui::ROOT, "Name", "");
        ui.layout();
        // [expandable, expanded, collapsed, has popup]
        assert_eq!(states(&ui, "Files"), [true, false, false, true]);
        assert_eq!(states(&ui, "Name"), [false, false, false, true]);
        ui.set_expanded(app, true);
        assert_eq!(states(&ui, "Files"), [true, true, false, true]);
    }

    /// What an in-process AT-SPI adapter told the bus.
    #[derive(Default)]
    struct Heard {
        /// The announcements: their text and politeness.
        announcements: Vec<(String, String)>,
        /// The windows deactivated, by name.
        deactivated: Vec<String>,
        /// The focus gained, the window state made active and the windows activated, in the
        /// order the bus heard them: `focused`, `active` and `activate <name>`.
        activation: Vec<String>,
        /// The expanded states reported, in order: `true` for expanded, `false` for collapsed.
        expanded: Vec<bool>,
        /// The nodes with interfaces registered on the bus, and their interfaces' bits.
        registered: std::collections::HashMap<accesskit_atspi_common::FullNodeId, u32>,
    }
    type Bus = std::sync::Arc<std::sync::Mutex<Heard>>;

    /// An AT-SPI adapter of `ui` in-process, unfocused, and what it tells the bus.
    fn at_spi(ui: &Ui) -> (accesskit_atspi_common::Adapter, Bus) {
        at_spi_focused(ui, false)
    }

    fn at_spi_focused(ui: &Ui, focused: bool) -> (accesskit_atspi_common::Adapter, Bus) {
        use accesskit::{ActionHandler, ActionRequest};
        use accesskit_atspi_common::{
            Adapter, AdapterCallback, AppContext, Event, FullNodeId, InterfaceSet, ObjectEvent,
            State, WindowBounds, WindowEvent,
        };
        struct Recorder(Bus);
        impl AdapterCallback for Recorder {
            fn register_interfaces(&self, _: &Adapter, id: FullNodeId, set: InterfaceSet) {
                let mut heard = self.0.lock().expect("not poisoned");
                *heard.registered.entry(id).or_default() |= set.bits();
            }
            fn unregister_interfaces(&self, _: &Adapter, id: FullNodeId, set: InterfaceSet) {
                let mut heard = self.0.lock().expect("not poisoned");
                if let Some(bits) = heard.registered.get_mut(&id) {
                    *bits &= !set.bits();
                }
                heard.registered.retain(|_, bits| *bits != 0);
            }
            fn emit_event(&self, _: &Adapter, event: Event) {
                let mut heard = self.0.lock().expect("not poisoned");
                match event {
                    Event::Object {
                        event: ObjectEvent::Announcement(text, politeness),
                        ..
                    } => heard.announcements.push((text, format!("{politeness:?}"))),
                    Event::Window {
                        name,
                        event: WindowEvent::Deactivated,
                        ..
                    } => heard.deactivated.push(name),
                    Event::Window {
                        name,
                        event: WindowEvent::Activated,
                        ..
                    } => heard.activation.push(format!("activate {name}")),
                    Event::Object {
                        event: ObjectEvent::StateChanged(State::Focused, true),
                        ..
                    } => heard.activation.push("focused".into()),
                    Event::Object {
                        event: ObjectEvent::StateChanged(State::Active, true),
                        ..
                    } => heard.activation.push("active".into()),
                    Event::Object {
                        event: ObjectEvent::StateChanged(State::Expanded, expanded),
                        ..
                    } => heard.expanded.push(expanded),
                    _ => {}
                }
            }
        }
        struct NoActions;
        impl ActionHandler for NoActions {
            fn do_action(&mut self, _: ActionRequest) {}
        }
        let heard = Bus::default();
        let adapter = Adapter::new(
            &AppContext::new(None),
            Recorder(heard.clone()),
            tree_update(ui, 1.0),
            focused,
            WindowBounds::default(),
            NoActions,
        );
        (adapter, heard)
    }

    /// The root reads as the role the application sets, named by the title, as an on-screen
    /// display (`status`) and an end-of-session dialog (`alertdialog`) need them (doc_osd.md
    /// OD11, OD18, requirement S2); a window by default.
    #[test]
    fn the_root_takes_the_role_the_application_sets() {
        use accesskit_atspi_common::Role as AtspiRole;
        let root = |ui: &Ui| {
            let (adapter, _) = at_spi(ui);
            let root = adapter.platform_node(adapter.root_id());
            (root.role().expect("a role"), root.name().expect("a name"))
        };
        let mut ui = Ui::new("Volume 45 percent", Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Label("45".into()));
        ui.layout();
        assert_eq!(root(&ui), (AtspiRole::Frame, "Volume 45 percent".into()));
        ui.root_role = RootRole::Status;
        assert_eq!(
            root(&ui),
            (AtspiRole::StatusBar, "Volume 45 percent".into())
        );
        ui.root_role = RootRole::AlertDialog;
        ui.title = "Shut down now?".into();
        assert_eq!(root(&ui), (AtspiRole::Alert, "Shut down now?".into()));
    }

    /// A dialog's root reads as a modal dialog, and an alert dialog's keeps its role, modal too,
    /// as GTK's modal windows and alert dialogs do.
    #[test]
    fn a_dialog_reads_as_a_modal_dialog() {
        use accesskit_atspi_common::{Role as AtspiRole, State};
        let root = |ui: &Ui| {
            let (adapter, _) = at_spi(ui);
            let root = adapter.platform_node(adapter.root_id());
            let modal = root.state().contains(State::Modal);
            (root.role().expect("a role"), modal)
        };
        let mut ui = Ui::new("A dialog", Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Close".into()));
        ui.layout();
        assert_eq!(root(&ui), (AtspiRole::Frame, false));
        ui.set_dialog();
        assert_eq!(root(&ui), (AtspiRole::Dialog, true));
        let mut alert = Ui::new("Replace the newer layout?", Theme::default(), false);
        alert.root_role = RootRole::AlertDialog;
        alert.add(Ui::ROOT, Kind::Button("Replace".into()));
        alert.layout();
        alert.set_dialog();
        assert_eq!(root(&alert), (AtspiRole::Alert, true));
    }

    /// The radios of a group read as radio buttons, the active one checked, where the toggles
    /// read as GTK's toggle buttons, pressed (doc_osd.md OD19, requirement S2). Activating
    /// another moves the check, as for the toggles.
    #[test]
    fn radios_read_as_radio_buttons_and_toggles_as_toggle_buttons() {
        use accesskit_atspi_common::{Role as AtspiRole, State};
        let mut ui = Ui::new("What did you plug in?", Theme::default(), false);
        let choices = ui.add(Ui::ROOT, Kind::Column);
        let headphones = ui.radio(choices, "Headphones", true);
        let headset = ui.radio(choices, "Headset with microphone", false);
        let row = ui.add(Ui::ROOT, Kind::Row);
        ui.toggle(row, "Island", true);
        ui.layout();
        let read = |ui: &Ui, name: &str| {
            let (adapter, _) = at_spi(ui);
            let root = adapter.platform_node(adapter.root_id());
            let node = (0..root.child_count().expect("children"))
                .filter_map(|i| root.child_at_index(usize::try_from(i).ok()?).ok()?)
                .map(|child| root.relative(child))
                .find(|child| child.name().ok().as_deref() == Some(name))
                .expect("the node reaches AT-SPI");
            let state = node.state();
            let states = [State::Checkable, State::Checked, State::Pressed];
            (
                node.role().expect("a role"),
                states.map(|s| state.contains(s)),
            )
        };
        let radio = AtspiRole::RadioButton;
        assert_eq!(read(&ui, "Headphones"), (radio, [true, true, false]));
        assert_eq!(
            read(&ui, "Headset with microphone"),
            (radio, [true, false, false])
        );
        let toggle = (AtspiRole::ToggleButton, [false, false, true]);
        assert_eq!(read(&ui, "Island"), toggle);
        assert_eq!(ui.activate(headset), Some(Event::Selected(headset)));
        assert!(!ui.is_active(headphones));
        assert_eq!(read(&ui, "Headphones"), (radio, [true, false, false]));
        assert_eq!(
            read(&ui, "Headset with microphone"),
            (radio, [true, true, false])
        );
    }

    /// A drop-down reaches AT-SPI as GTK's DropDown with the name and the tooltip the panels set:
    /// a combo box named by its chosen item, with its own name as its description, renamed on
    /// every choice through the updates a live adapter takes; a description or a tooltip set on
    /// it describes it in place of its name; without items it has no name, as GTK's.
    #[test]
    fn a_drop_down_reads_as_gtks_named_by_its_chosen_item() {
        use accesskit_atspi_common::{Adapter, Role as AtspiRole};
        let read = |adapter: &Adapter| {
            let root = adapter.platform_node(adapter.root_id());
            let combo = (0..root.child_count().expect("children"))
                .filter_map(|i| root.child_at_index(usize::try_from(i).ok()?).ok()?)
                .map(|child| root.relative(child))
                .find(|child| child.role().ok() == Some(AtspiRole::ComboBox))
                .expect("the combo box reaches AT-SPI");
            let read = (combo.name(), combo.description());
            (read.0.expect("a name"), read.1.expect("a description"))
        };
        let publish = |ui: &mut Ui, adapter: &mut Adapter| {
            ui.layout();
            for update in tree_updates(ui, 1.0, true) {
                adapter.update(update);
            }
        };
        let mut ui = Ui::new("Drop-down", Theme::default(), false);
        let players = ui.drop_down(Ui::ROOT, "Media player", &["Spotify", "Firefox"], 0);
        ui.layout();
        let (mut adapter, _) = at_spi(&ui);
        assert_eq!(read(&adapter), ("Spotify".into(), "Media player".into()));
        assert_eq!(ui.choose(players, 1), Some(Event::Changed(players)));
        publish(&mut ui, &mut adapter);
        assert_eq!(read(&adapter), ("Firefox".into(), "Media player".into()));
        ui.set_tooltip(players, Some("Choose a player"));
        publish(&mut ui, &mut adapter);
        assert_eq!(read(&adapter), ("Firefox".into(), "Choose a player".into()));
        ui.set_description(players, Some("The player the keys control"));
        publish(&mut ui, &mut adapter);
        assert_eq!(
            read(&adapter),
            ("Firefox".into(), "The player the keys control".into())
        );
        let mut empty = Ui::new("Drop-down", Theme::default(), false);
        empty.drop_down(Ui::ROOT, "Media player", &[], 0);
        empty.layout();
        let (adapter, _) = at_spi(&empty);
        assert_eq!(read(&adapter), (String::new(), "Media player".into()));
    }

    /// An announcement reaches AT-SPI once, at polite priority, from a live region that leaves
    /// the tree with the next update, so the tree holds no stale text; the same text announced
    /// again is heard again (doc_osd.md OD11, requirement S2).
    #[test]
    fn an_announcement_is_heard_once_and_leaves_no_node() {
        let mut ui = Ui::new("Volume", Theme::default(), false);
        ui.root_role = RootRole::Status;
        ui.add(Ui::ROOT, Kind::Label("45".into()));
        ui.layout();
        let (mut adapter, heard) = at_spi(&ui);
        let children = |adapter: &accesskit_atspi_common::Adapter| {
            let root = adapter.platform_node(adapter.root_id());
            root.child_count().expect("children")
        };
        let before = children(&adapter);
        for _ in 0..2 {
            ui.announce("Volume 45 percent", Priority::Polite);
            let updates = tree_updates(&mut ui, 1.0, true);
            assert_eq!(updates.len(), 2);
            for update in updates {
                adapter.update(update);
            }
            assert_eq!(children(&adapter), before);
        }
        // Nothing more is announced once it was.
        for update in tree_updates(&mut ui, 1.0, true) {
            adapter.update(update);
        }
        let polite = ("Volume 45 percent".to_owned(), "Polite".to_owned());
        let heard = heard.lock().expect("not poisoned");
        assert_eq!(heard.announcements, [polite.clone(), polite]);
    }

    /// An assertive announcement reaches AT-SPI as assertive, which interrupts the screen reader:
    /// a critical notification's (doc_bar.md BR4, doc_notification_center.md NC11,
    /// doc_accessibility.md AX6). The priority goes with its text: a later polite one is polite.
    #[test]
    fn an_assertive_announcement_is_heard_as_assertive() {
        let mut ui = Ui::new("Notifications", Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Label("Battery".into()));
        ui.layout();
        let (mut adapter, heard) = at_spi(&ui);
        for (text, priority) in [
            ("Battery critically low", Priority::Assertive),
            ("Battery charging", Priority::Polite),
        ] {
            ui.announce(text, priority);
            for update in tree_updates(&mut ui, 1.0, true) {
                adapter.update(update);
            }
        }
        let heard = heard.lock().expect("not poisoned");
        let expected = [
            ("Battery critically low".to_owned(), "Assertive".to_owned()),
            ("Battery charging".to_owned(), "Polite".to_owned()),
        ];
        assert_eq!(heard.announcements, expected);
    }

    /// A refused sign-in, as the greeter draws it: the fields wait insensitive, then they go and
    /// others come, with the error announced and the focus set in the new field. A screen reader
    /// hears the error, then the field it is in, empty, though the field has the node of the one
    /// that went.
    #[test]
    fn a_refused_sign_in_is_heard_with_its_empty_field() {
        let fill = |ui: &mut Ui, row| {
            let field = ui.trusted_password(row, "Password");
            ui.add(row, Kind::Button("Sign in".into()));
            field
        };
        let mut ui = Ui::new("Sign in", Theme::default(), false);
        let row = ui.add(Ui::ROOT, Kind::Row);
        ui.add(Ui::ROOT, Kind::Button("Restart".into()));
        let field = fill(&mut ui, row);
        ui.set_focus(Some(field));
        ui.commit("hunter2");
        ui.layout();
        let (mut adapter, heard) = at_spi_focused(&ui, true);
        let publish = |ui: &mut Ui, adapter: &mut accesskit_atspi_common::Adapter| {
            for update in tree_updates(ui, 1.0, true) {
                adapter.update(update);
            }
        };
        let was = node_id(&ui, field);
        ui.set_field_text(field, "");
        for id in ui.widget(row).children.clone() {
            ui.set_sensitive(id, false);
        }
        ui.layout();
        publish(&mut ui, &mut adapter);
        heard.lock().expect("not poisoned").activation.clear();

        ui.remove_children(row);
        let field = fill(&mut ui, row);
        ui.layout();
        ui.set_focus(Some(field));
        ui.layout();
        ui.announce("Wrong password.", Priority::Assertive);
        publish(&mut ui, &mut adapter);
        assert_eq!(node_id(&ui, field), was);
        let heard = heard.lock().expect("not poisoned");
        let error = ("Wrong password.".to_owned(), "Assertive".to_owned());
        assert_eq!(heard.announcements, [error]);
        assert_eq!(heard.activation, ["focused"]);
        let update = tree_update(&ui, 1.0);
        let node = |id| update.nodes.iter().find(|(node, _)| *node == id);
        let (_, field) = node(update.focus).expect("the focus");
        assert_eq!(field.value().unwrap_or_default(), "");
    }

    /// An announcement pending when a surface opens is heard once, at the first publication: the
    /// tree the adapter activates with, the driver's first tree of the surface, does not hold
    /// it, since the bridge registers a live region it starts with without speaking it, and
    /// speaks one only as an update adds it (#1267).
    #[test]
    fn an_announcement_pending_when_a_surface_opens_is_heard_once() {
        let mut ui = Ui::new("Battery", Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Power mode".into()));
        ui.layout();
        ui.announce("The action did not complete.", Priority::Polite);
        let (mut adapter, heard) = at_spi(&ui);
        for _ in 0..2 {
            for update in tree_updates(&mut ui, 1.0, true) {
                adapter.update(update);
            }
        }
        let heard = heard.lock().expect("not poisoned");
        let expected = [(
            "The action did not complete.".to_owned(),
            "Polite".to_owned(),
        )];
        assert_eq!(heard.announcements, expected);
    }

    /// A surface's adapter activates on the bus's thread, and may still be inactive at the
    /// surface's first publish, whose updates it drops: an announcement pending then waits for
    /// the publish after the activation, and is heard once (#1267).
    #[test]
    fn an_announcement_published_before_the_adapter_activates_is_heard_once_after() {
        let mut ui = Ui::new("Battery", Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Power mode".into()));
        ui.layout();
        ui.announce("The action did not complete.", Priority::Polite);
        // The first publish, to an adapter not active yet: its updates are dropped.
        let dropped = tree_updates(&mut ui, 1.0, false);
        assert_eq!(dropped.len(), 1, "the tree alone, without the announcement");
        // The adapter activates with the last update, then hears the next publishes.
        let (mut adapter, heard) = at_spi(&ui);
        for _ in 0..2 {
            for update in tree_updates(&mut ui, 1.0, true) {
                adapter.update(update);
            }
        }
        let heard = heard.lock().expect("not poisoned");
        let expected = [(
            "The action did not complete.".to_owned(),
            "Polite".to_owned(),
        )];
        assert_eq!(heard.announcements, expected);
    }

    /// A row's labels offer AT-SPI's Text interface, as GTK's labels do: Orca reads a focused
    /// list row's second line only through it (`_get_presentable_descendants`, Orca 49), and
    /// their runs stay out of the AT-SPI tree.
    #[test]
    fn a_label_offers_the_text_interface_as_gtks() {
        use accesskit_atspi_common::PlatformNode;
        fn find(node: &PlatformNode, name: &str) -> Option<PlatformNode> {
            if node.name().ok()? == name {
                return Some(node.clone());
            }
            (0..node.child_count().ok()?).find_map(|i| {
                let child = node.relative(node.child_at_index(usize::try_from(i).ok()?).ok()??);
                find(&child, name)
            })
        }
        let mut ui = Ui::new("Lists", Theme::default(), false);
        let list = ui.list(Ui::ROOT, "Rows");
        let row = ui.list_row(list, "Row 1");
        let column = ui.add(row, Kind::Column);
        ui.add(column, Kind::Label("Row 1".into()));
        ui.add(column, Kind::Label("A second line".into()));
        ui.layout();
        let (adapter, _) = at_spi(&ui);
        let root = adapter.platform_node(adapter.root_id());
        let line = find(&root, "A second line").expect("the label reaches AT-SPI");
        assert_eq!(line.supports_text().ok(), Some(true));
        assert_eq!(
            line.child_count().ok(),
            Some(0),
            "its run is not a node of AT-SPI"
        );
    }

    /// A list's heading reads as a heading named by its text, which Orca's heading navigation
    /// finds, and not as an unnamed item of the list (#1879).
    #[test]
    fn a_list_heading_reads_as_a_named_heading() {
        use accesskit_atspi_common::{PlatformNode, Role as AtspiRole};
        fn find(node: &PlatformNode, name: &str) -> Option<PlatformNode> {
            if node.name().ok()? == name {
                return Some(node.clone());
            }
            (0..node.child_count().ok()?).find_map(|i| {
                let child = node.relative(node.child_at_index(usize::try_from(i).ok()?).ok()??);
                find(&child, name)
            })
        }
        let mut ui = Ui::new("Settings", Theme::default(), false);
        let list = ui.list(Ui::ROOT, "Pages");
        ui.list_row(list, "Accessibility");
        ui.list_heading(list, "System");
        ui.list_row(list, "About");
        ui.layout();
        let (adapter, _) = at_spi(&ui);
        let root = adapter.platform_node(adapter.root_id());
        let list = find(&root, "Pages").expect("the list reaches AT-SPI");
        let children: Vec<(AtspiRole, String)> = (0..list.child_count().expect("children"))
            .filter_map(|i| list.child_at_index(usize::try_from(i).ok()?).ok()?)
            .map(|child| list.relative(child))
            .map(|child| (child.role().expect("a role"), child.name().expect("a name")))
            .collect();
        assert_eq!(
            children,
            [
                (AtspiRole::ListItem, "Accessibility".into()),
                (AtspiRole::Heading, "System".into()),
                (AtspiRole::ListItem, "About".into()),
            ]
        );
    }

    impl Bridge for accesskit_atspi_common::Adapter {
        fn set_focused(&mut self, focused: bool) {
            self.update_window_focus_state(focused);
        }

        fn apply(&mut self, update: TreeUpdate) {
            self.update(update);
        }
    }

    /// A window taking the keyboard back, as one does when its dialog closes, reports the focus
    /// of the widget that takes it before the window's activation, as GTK 4.20 does: Orca then
    /// says the window's name and role, not its name alone (#1123; the second change of
    /// `vendor/accesskit_atspi_common`).
    #[test]
    fn a_window_taking_the_keyboard_back_reports_the_focus_before_its_activation() {
        let mut ui = Ui::new("Gallery", Theme::default(), false);
        let button = ui.add(Ui::ROOT, Kind::Button("Open the dialog".into()));
        ui.layout();
        ui.set_focus(Some(button));
        let (mut adapter, heard) = at_spi(&ui);
        assert!(heard.lock().expect("not poisoned").activation.is_empty());
        adapter.update_window_focus_state(true);
        let heard = heard.lock().expect("not poisoned");
        assert_eq!(heard.activation, ["focused", "activate Gallery", "active"]);
    }

    /// A scroll reaches AT-SPI as GTK's ScrolledWindow does, a scroll pane, and a group as a
    /// panel: the AX17 walk judges a row scrolled out of view by its scroll pane's viewport
    /// (the fourth change of `vendor/accesskit_atspi_common`).
    #[test]
    fn a_scroll_reaches_at_spi_as_a_scroll_pane() {
        use accesskit_atspi_common::Role as AtspiRole;
        let mut ui = Ui::new("Settings", Theme::default(), false);
        let scroll = ui.scroll(Ui::ROOT, 100.0);
        let group = ui.add(scroll, Kind::Group("Typing".into()));
        ui.add(group, Kind::Button("Sticky keys".into()));
        ui.layout();
        let (adapter, _) = at_spi(&ui);
        let root = adapter.platform_node(adapter.root_id());
        let child = |node: &accesskit_atspi_common::PlatformNode| {
            node.child_at_index(0)
                .ok()
                .flatten()
                .map(|c| node.relative(c))
        };
        let pane = child(&root).expect("the scroll reaches AT-SPI");
        assert_eq!(pane.role().expect("a role"), AtspiRole::ScrollPane);
        let panel = child(&pane).expect("the group reaches AT-SPI");
        assert_eq!(
            (panel.role().expect("a role"), panel.name().expect("a name")),
            (AtspiRole::Panel, "Typing".to_owned())
        );
    }

    /// A menu button taking the focus reports its expanded state with it the first time, as GTK
    /// 4.20 does: Orca then says "collapsed" for each one once, as for GTK's (AX6; the third
    /// change of `vendor/accesskit_atspi_common`). A plain button reports none.
    #[test]
    fn a_menu_button_taking_the_focus_reports_its_expanded_state() {
        let mut ui = Ui::new("Bar", Theme::default(), false);
        let plain = ui.add(Ui::ROOT, Kind::Button("Workspaces".into()));
        let menu = ui.add(Ui::ROOT, Kind::Button("Power".into()));
        ui.set_has_popup(menu, true);
        ui.layout();
        let (mut adapter, heard) = at_spi_focused(&ui, true);
        ui.set_focus(Some(plain));
        for update in tree_updates(&mut ui, 1.0, true) {
            adapter.update(update);
        }
        assert!(heard.lock().expect("not poisoned").expanded.is_empty());
        ui.set_focus(Some(menu));
        for update in tree_updates(&mut ui, 1.0, true) {
            adapter.update(update);
        }
        assert_eq!(heard.lock().expect("not poisoned").expanded, [false]);
        for focus in [plain, menu] {
            ui.set_focus(Some(focus));
            for update in tree_updates(&mut ui, 1.0, true) {
                adapter.update(update);
            }
        }
        assert_eq!(
            heard.lock().expect("not poisoned").expanded,
            [false],
            "once"
        );
    }

    /// An announcement asked for before a surface leaves the accessibility tree and not yet
    /// published, or while it is out, is never heard (`Ui::announce`).
    #[test]
    fn a_surface_out_of_the_tree_announces_nothing() {
        let mut ui = Ui::new("Volume", Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Mute".into()));
        ui.layout();
        let (mut adapter, heard) = at_spi(&ui);
        ui.announce("Volume 45 percent", Priority::Polite);
        leave(&mut adapter, &Mutex::new(None), &mut ui, 1.0, false);
        assert!(
            ui.announcement.is_none(),
            "the next adapter would announce it"
        );
        ui.announce("Volume 50 percent", Priority::Polite);
        let tree = rejoining(&mut ui, 1.0);
        assert!(tree.nodes.iter().all(|(id, _)| *id != ANNOUNCEMENT));
        let (mut adapter, again) = at_spi(&ui);
        for update in tree_updates(&mut ui, 1.0, true) {
            adapter.update(update);
        }
        assert!(heard.lock().expect("not poisoned").announcements.is_empty());
        assert!(again.lock().expect("not poisoned").announcements.is_empty());
    }

    /// A surface leaving the accessibility tree first deactivates its window when it was the
    /// active one, then unregisters every node of it, the root included, from the bus, and
    /// leaves an adapter not active yet no tree to register: what `Surface::withdraw` does
    /// before it drops the adapter, which unregisters none (requirement S2).
    #[test]
    fn a_surface_leaving_deactivates_its_window_and_leaves_nothing_on_the_bus() {
        let mut ui = Ui::new("What did you plug in?", Theme::default(), false);
        ui.root_role = RootRole::AlertDialog;
        let choices = ui.add(Ui::ROOT, Kind::Column);
        ui.radio(choices, "Headphones", true);
        ui.radio(choices, "Headset with microphone", false);
        ui.add(Ui::ROOT, Kind::Button("Hide status".into()));
        ui.layout();
        let (mut adapter, heard) = at_spi_focused(&ui, true);
        assert!(heard.lock().expect("not poisoned").registered.len() > 1);
        let initial = Mutex::new(Some(tree_update(&ui, 1.0)));
        leave(&mut adapter, &initial, &mut ui, 1.0, true);
        let heard = heard.lock().expect("not poisoned");
        assert_eq!(heard.deactivated, ["What did you plug in?"]);
        assert!(heard.registered.is_empty(), "{:?}", heard.registered);
        let initial = initial.lock().expect("not poisoned");
        assert!(
            initial.is_none(),
            "an adapter not active yet would register the whole tree"
        );
    }

    #[test]
    fn a_menu_item_carries_its_accelerator_as_its_keyboard_shortcut() {
        let mut ui = Ui::new("Files", Theme::default(), false);
        let menu = ui.add(Ui::ROOT, Kind::Menu);
        let item = ui.add(menu, Kind::MenuItem("Location".into()));
        let check = ui.menu_check(menu, "Hidden Files", false);
        ui.set_accelerator(item, Some(crate::Accelerator::char('l').ctrl()));
        ui.set_accelerator(check, Some(crate::Accelerator::char('h').ctrl()));
        ui.layout();

        assert_eq!(node(&ui, item, 1.0).keyboard_shortcut(), Some("Ctrl+L"));
        assert_eq!(node(&ui, check, 1.0).keyboard_shortcut(), Some("Ctrl+H"));
    }
}
