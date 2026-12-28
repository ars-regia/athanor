use super::*;
use crate::a11y::{node, node_id, tree_update};
use crate::accelerator::{Accelerator, AcceleratorScope};
use crate::theme::Theme;
use crate::widget::{Event, Key, PointerButton};
use accesskit::{Action, ActionRequest, NodeId, TreeId};
use std::collections::HashSet;

/// Whether a list's items have keys.
#[derive(Clone, Copy, PartialEq)]
enum Keys {
    Set,
    Unset,
}

/// The networks page: a button above, one group per name of `items` with a label, a "Connect"
/// and a "Forget" button, and a button below. The buttons of an item have the names of any
/// other's.
fn page(items: &[&str], keys: Keys) -> Ui {
    let mut ui = Ui::new("Networks", Theme::default(), false);
    ui.add(Ui::ROOT, Kind::Button("Above".into()));
    let list = ui.add(Ui::ROOT, Kind::Column);
    fill(&mut ui, list, items, keys);
    ui.add(Ui::ROOT, Kind::Button("Below".into()));
    ui.layout();
    ui
}

fn fill(ui: &mut Ui, list: WidgetId, items: &[&str], keys: Keys) {
    for item in items {
        let row = ui.add(list, Kind::Row);
        if keys == Keys::Set {
            ui.set_key(row, item);
        }
        ui.add(row, Kind::Label((*item).into()));
        ui.add(row, Kind::Button("Connect".into()));
        ui.add(row, Kind::Button("Forget".into()));
    }
}

fn list_of(ui: &Ui) -> WidgetId {
    ui.widget(Ui::ROOT).children[1]
}

/// The button `name` of the item `item`.
fn button(ui: &Ui, item: &str, name: &str) -> WidgetId {
    let rows = &ui.widget(list_of(ui)).children;
    let row = rows.iter().find(|&&row| {
        let label = ui.widget(row).children[0];
        matches!(&ui.widget(label).kind, Kind::Label(t) if t == item)
    });
    let children = &ui.widget(*row.expect("the item")).children;
    children[if name == "Connect" { 1 } else { 2 }]
}

/// What the focus is on, as "item/button", or the button's own name outside the items.
fn on(ui: &Ui) -> Option<String> {
    let focus = ui.focus()?;
    let Kind::Button(name) = &ui.widget(focus).kind else {
        return Some("another kind".into());
    };
    let row = ui.widget(focus).parent.expect("a parent");
    match ui.widget(row).children.first().map(|&c| &ui.widget(c).kind) {
        Some(Kind::Label(item)) => Some(format!("{item}/{name}")),
        _ => Some(name.clone()),
    }
}

/// The two ways an application draws a view again.
const WAYS: [&str; 2] = ["swap", "refill"];

/// `old` drawn again with `items`, by a new `Ui` or by filling its list again.
fn again(way: &str, mut old: Ui, items: &[&str], keys: Keys) -> Ui {
    if way == "swap" {
        let mut new = page(items, keys);
        new.carry(&old);
        new.layout();
        return new;
    }
    let list = list_of(&old);
    old.remove_children(list);
    fill(&mut old, list, items, keys);
    old.layout();
    old
}

fn focused(items: &[&str], keys: Keys, item: &str, name: &str) -> Ui {
    let mut ui = page(items, keys);
    let id = button(&ui, item, name);
    ui.set_focus(Some(id));
    ui
}

#[test]
fn the_focus_stays_on_the_item_that_moved() {
    for way in WAYS {
        let old = focused(&["a", "b", "c"], Keys::Set, "b", "Forget");
        let new = again(way, old, &["c", "x", "a", "b"], Keys::Set);
        assert_eq!(on(&new).as_deref(), Some("b/Forget"), "{way}");
    }
}

#[test]
fn the_focus_of_an_item_that_went_is_on_nothing_and_tab_goes_on_from_there() {
    for way in WAYS {
        for (backwards, items, stop) in [
            (false, &["a", "c"][..], "c/Connect"),
            (true, &["a", "c"][..], "a/Forget"),
            // The last one, the first one, and all of them.
            (false, &["a"][..], "Below"),
            (true, &["c"][..], "Above"),
            (false, &[][..], "Below"),
            (true, &[][..], "Above"),
        ] {
            let old = focused(&["a", "b", "c"], Keys::Set, "b", "Connect");
            let mut new = again(way, old, items, Keys::Set);
            assert_eq!(on(&new), None, "{way} {items:?}");
            // Enter and Space act on nothing.
            for key in [Key::Enter, Key::Text(" ".into())] {
                assert_eq!(new.key(key.clone()), None, "{way}");
                assert_eq!(new.release_key(key), None, "{way}");
            }
            new.key(if backwards { Key::BackTab } else { Key::Tab });
            assert_eq!(
                on(&new).as_deref(),
                Some(stop),
                "{way} {items:?} {backwards}"
            );
        }
    }
}

#[test]
fn the_place_outlives_the_next_rebuilds() {
    for way in WAYS {
        let mut ui = focused(&["a", "b", "c", "d"], Keys::Set, "b", "Connect");
        for items in [&["a", "c", "d"][..], &["a", "d"], &["d", "e"]] {
            ui = again(way, ui, items, Keys::Set);
            assert_eq!(on(&ui), None, "{way}");
        }
        ui.key(Key::Tab);
        assert_eq!(on(&ui).as_deref(), Some("d/Connect"), "{way}");
    }
}

/// Without a key the labels beside a control tell its item: Enter on the "Forget" of a network
/// must not forget another one that took its row.
#[test]
fn an_unkeyed_control_keeps_the_focus_only_beside_the_same_labels() {
    for way in WAYS {
        for (items, stays) in [
            (&["b"][..], false),
            (&["a"][..], true),
            (&["b", "a"][..], true),
            (&["b", "c"][..], false),
            (&[][..], false),
        ] {
            let old = focused(&["a"], Keys::Unset, "a", "Forget");
            let mut new = again(way, old, items, Keys::Unset);
            assert_eq!(
                on(&new).as_deref(),
                stays.then_some("a/Forget"),
                "{way} {items:?}"
            );
            assert_eq!(new.key(Key::Enter).is_some(), stays, "{way} {items:?}");
        }
        // Nothing tells which of two equal ones it was.
        let old = focused(&["a", "a"], Keys::Unset, "a", "Connect");
        let new = again(way, old, &["a", "a"], Keys::Unset);
        assert_eq!(on(&new), None, "{way}");
    }
    // Nor do two items with one key.
    let old = focused(&["a", "a"], Keys::Set, "a", "Connect");
    let new = again("swap", old, &["a", "a"], Keys::Set);
    assert_eq!(on(&new), None);
}

/// Which labels are beside a control: those of the nearest container that has any, down to the
/// columns of text in it, up to one that has a name. What a label far from it says, or one over
/// it in a layer of its own, is about something else; a label with a key of its own may change.
#[test]
fn the_labels_beside_a_control_are_those_of_its_nearest_container() {
    #[derive(Clone, Copy, Debug)]
    enum Text {
        /// In a column of the control's row.
        Beside,
        /// Above the control's group, which has no label.
        Above,
        /// The same, for a group with a name.
        AboveNamed,
        /// The row's, when the column in the row that holds the control has a label too.
        Farther,
        /// In a scroll beside the control.
        Scrolled,
        /// In the layer the control is in.
        Layer,
        /// Beside it, with a key.
        Keyed,
        /// Beside it, in a row with a key: an item, whose text may change.
        Item,
        /// Beside it, in a row without one, inside a section that has one.
        Section,
        /// In a row beside it that holds another control, whose labels are that control's.
        Other,
    }
    for (place, stays) in [
        (Text::Beside, false),
        (Text::Above, false),
        (Text::AboveNamed, true),
        (Text::Farther, true),
        (Text::Scrolled, true),
        (Text::Layer, true),
        (Text::Keyed, true),
        (Text::Item, true),
        (Text::Section, false),
        (Text::Other, true),
    ] {
        let view = |text: &str| {
            let mut ui = Ui::new("t", Theme::default(), false);
            let label = |ui: &mut Ui, on| ui.add(on, Kind::Label(text.into()));
            let mut on = ui.add(Ui::ROOT, Kind::Row);
            match place {
                Text::Beside => {
                    let column = ui.add(on, Kind::Column);
                    label(&mut ui, column);
                }
                Text::Above => {
                    label(&mut ui, on);
                    on = ui.add(on, Kind::Column);
                }
                Text::AboveNamed => {
                    label(&mut ui, on);
                    on = ui.add(on, Kind::Group("Wi-Fi".into()));
                }
                Text::Farther => {
                    label(&mut ui, on);
                    on = ui.add(on, Kind::Column);
                    ui.add(on, Kind::Label("Near".into()));
                }
                Text::Scrolled => {
                    let scroll = ui.scroll(on, 80.0);
                    label(&mut ui, scroll);
                }
                Text::Layer => {
                    on = ui.fixed(on);
                    label(&mut ui, on);
                }
                Text::Keyed => {
                    let id = label(&mut ui, on);
                    ui.set_key(id, "time");
                }
                Text::Item => {
                    ui.set_key(on, "item");
                    label(&mut ui, on);
                }
                Text::Section => {
                    ui.set_key(on, "networks");
                    on = ui.add(on, Kind::Row);
                    label(&mut ui, on);
                }
                Text::Other => {
                    let row = ui.add(on, Kind::Row);
                    label(&mut ui, row);
                    ui.add(row, Kind::Button("Connect".into()));
                }
            }
            let button = ui.add(on, Kind::Button("Forget".into()));
            ui.layout();
            (ui, button)
        };
        let (mut old, button) = view("a");
        old.set_focus(Some(button));
        let (mut new, button) = view("b");
        new.carry(&old);
        assert_eq!(new.focus(), stays.then_some(button), "{place:?}");
        let same = node_id(&new, button) == node_id(&old, old.focus().expect("the focus"));
        assert_eq!(same, stays, "{place:?}: the accessible object");
    }
}

/// A section's key says nothing of the items in it, which have none: a press on the "Forget" of
/// one never clicks that of another in its place.
#[test]
fn a_press_in_a_section_with_a_key_is_for_the_item_it_was_on() {
    let section = |item: &str| {
        let mut ui = page(&[item], Keys::Unset);
        let list = list_of(&ui);
        ui.set_key(list, "networks");
        ui
    };
    for (item, clicked) in [("a", true), ("b", false)] {
        let mut old = section("a");
        let r = old.widget(button(&old, "a", "Forget")).rect;
        let (x, y) = (r.center_x(), r.y + r.h / 2.0);
        old.pointer_press(x, y, PointerButton::Primary);
        let mut new = section(item);
        new.carry(&old);
        new.layout();
        let event = new.pointer_release(x, y, PointerButton::Primary);
        let same = Event::Clicked(button(&new, item, "Forget"));
        assert_eq!(event, clicked.then_some(same), "{item}");
    }
}

#[test]
fn the_message_on_a_missing_key_says_the_kind_and_never_the_name() {
    let old = focused(&["Private network", "b", "b"], Keys::Unset, "b", "Connect");
    let new = page(&["b", "b", "Private network"], Keys::Unset);
    let (was, now) = (Map::of(&old), Map::of(&new));
    let at = was.at(old.focus().expect("the focus")).expect("its item");
    let why = was.ambiguous(at, &now).expect("a message");
    assert!(why.contains("a button") && why.contains("set_key"), "{why}");
    assert!(
        !why.contains("Connect") && !why.contains("Private"),
        "{why}"
    );
    // An item that only went is no missing key.
    let old = focused(&["a", "b"], Keys::Set, "b", "Connect");
    let was = Map::of(&old);
    let at = was.at(old.focus().expect("the focus")).expect("its item");
    assert_eq!(was.ambiguous(at, &Map::of(&page(&["a"], Keys::Set))), None);
}

#[test]
fn the_builders_focus_ranks_below_the_place_of_a_keyed_item_that_went() {
    let old = focused(&["a", "b", "c"], Keys::Set, "b", "Connect");
    let mut new = page(&["a", "c"], Keys::Set);
    let first = new.widget(Ui::ROOT).children[0];
    new.set_focus(Some(first));
    new.carry(&old);
    new.layout();
    assert_eq!(
        on(&new),
        None,
        "a refresh does not jump to the first control"
    );
    new.key(Key::Tab);
    assert_eq!(on(&new).as_deref(), Some("c/Connect"));
    // Without a key it is what the builder says.
    let mut old = page(&["a"], Keys::Set);
    let extra = old.add(Ui::ROOT, Kind::Button("Extra".into()));
    old.layout();
    old.set_focus(Some(extra));
    let mut new = page(&["a"], Keys::Set);
    let first = new.widget(Ui::ROOT).children[0];
    new.set_focus(Some(first));
    new.carry(&old);
    assert_eq!(on(&new).as_deref(), Some("Above"));
}

#[test]
fn an_unkeyed_control_keeps_the_focus_by_its_name_alone() {
    for way in WAYS {
        let mut old = page(&["a"], Keys::Set);
        let below = *old.widget(Ui::ROOT).children.last().expect("the button");
        old.set_focus(Some(below));
        let new = again(way, old, &["a", "b"], Keys::Set);
        assert_eq!(on(&new).as_deref(), Some("Below"), "{way}");
    }
    // A name that changed is another control's, unless a key says it is not.
    for keyed in [false, true] {
        let build = |name: &str| {
            let mut ui = Ui::new("Media", Theme::default(), false);
            let play = ui.add(Ui::ROOT, Kind::Button(name.into()));
            if keyed {
                ui.set_key(play, "play");
            }
            ui.layout();
            (ui, play)
        };
        let (mut old, play) = build("Play");
        old.set_focus(Some(play));
        let (mut new, pause) = build("Pause");
        new.carry(&old);
        assert_eq!(new.focus(), keyed.then_some(pause));
    }
}

#[test]
fn a_control_hidden_or_insensitive_now_does_not_keep_the_focus() {
    for change in [Ui::set_visible, Ui::set_sensitive] {
        let old = focused(&["a", "b"], Keys::Set, "a", "Connect");
        let mut new = page(&["a", "b"], Keys::Set);
        let same = button(&new, "a", "Connect");
        change(&mut new, same, false);
        new.carry(&old);
        new.layout();
        assert_eq!(on(&new), None);
        new.key(Key::Tab);
        assert_eq!(on(&new).as_deref(), Some("a/Forget"));
    }
}

/// A list of rows, whose items take the focus themselves.
fn rows(items: &[&str]) -> (Ui, WidgetId) {
    let mut ui = Ui::new("Devices", Theme::default(), false);
    let list = ui.list(Ui::ROOT, "Devices");
    for item in items {
        ui.list_row(list, item);
    }
    ui.layout();
    (ui, list)
}

#[test]
fn the_focus_on_a_row_that_went_passes_to_its_neighbour() {
    for (after, stop) in [
        (&["c", "a"][..], Some("c")),
        (&["a"][..], Some("a")),
        (&["x"][..], None),
        (&[][..], None),
    ] {
        let (mut old, list) = rows(&["a", "b", "c"]);
        let b = old.widget(list).children[1];
        old.set_focus(Some(b));
        let (mut new, _) = rows(after);
        new.carry(&old);
        new.layout();
        let name = new
            .focus()
            .map(|id| called(&new.widget(id).kind).1.to_owned());
        assert_eq!(name.as_deref(), stop, "{after:?}");
    }
}

/// A row that is there but cannot be used now, as a network that is connecting: a second Enter
/// must not act on the next one, and the first redraw that can use it gives it the focus back,
/// unless the person went elsewhere.
#[test]
fn the_focus_waits_for_a_row_that_cannot_be_used_now() {
    let name = |ui: &Ui| {
        let focus = ui.focus()?;
        Some(called(&ui.widget(focus).kind).1.to_owned())
    };
    // The rows `items`, of which `busy` cannot be used.
    let draw = |way: &str, mut old: Ui, items: &[&str], busy: &str| {
        let list = |ui: &Ui| ui.widget(Ui::ROOT).children[0];
        let mut new = if way == "swap" {
            rows(items).0
        } else {
            let list = list(&old);
            old.remove_children(list);
            for item in items {
                old.list_row(list, item);
            }
            std::mem::replace(&mut old, rows(&[]).0)
        };
        for (at, item) in items.iter().enumerate() {
            let row = new.widget(list(&new)).children[at];
            new.set_sensitive(row, *item != busy);
        }
        if way == "swap" {
            new.carry(&old);
        }
        new.layout();
        new
    };
    const ALL: [&str; 3] = ["a", "b", "c"];
    for way in WAYS {
        for quiet in [false, true] {
            let waiting = || {
                let (mut ui, list) = rows(&ALL);
                let b = ui.widget(list).children[1];
                ui.set_focus(Some(b));
                ui.quiet_focus = quiet.then_some(b);
                let mut ui = draw(way, ui, &ALL, "b");
                assert_eq!(name(&ui), None, "{way}");
                assert_eq!(ui.key(Key::Enter), None, "{way}");
                // Also through a redraw that changes nothing, and one that moves it.
                for items in [ALL, ["c", "b", "a"]] {
                    ui = draw(way, ui, &items, "b");
                    assert_eq!(name(&ui), None, "{way}");
                }
                ui
            };
            let ui = draw(way, waiting(), &ALL, "");
            assert_eq!(name(&ui).as_deref(), Some("b"), "{way}");
            assert_eq!(ui.quiet_focus.is_some(), quiet, "{way}");
            // One that went while it was waited for: the next takes it.
            let ui = draw(way, waiting(), &["c", "a"], "");
            assert_eq!(name(&ui).as_deref(), Some("a"), "{way}");
            // The person went on to another.
            let mut ui = waiting();
            ui.key(Key::Tab);
            let there = name(&ui).expect("a stop");
            assert_ne!(there, "b", "{way}");
            let ui = draw(way, ui, &ALL, "");
            assert_eq!(name(&ui), Some(there), "{way}");
        }
    }
}

#[test]
fn a_quiet_focus_stays_quiet_and_one_with_its_ring_keeps_it() {
    for way in WAYS {
        for quiet in [false, true] {
            let mut old = focused(&["a", "b"], Keys::Set, "b", "Connect");
            old.quiet_focus = old.focus.filter(|_| quiet);
            let new = again(way, old, &["b", "a"], Keys::Set);
            assert!(new.focus().is_some());
            assert_eq!(new.quiet_focus.is_some(), quiet, "{way}");
        }
    }
}

#[test]
fn a_press_is_under_way_until_its_release_or_the_pointer_leaves() {
    let mut ui = page(&["a"], Keys::Set);
    let r = ui.widget(button(&ui, "a", "Connect")).rect;
    let (x, y) = (r.center_x(), r.y + r.h / 2.0);
    assert!(!ui.press_under_way());
    ui.pointer_press(x, y, PointerButton::Secondary);
    assert!(!ui.press_under_way(), "the menu's button holds nothing");
    ui.pointer_press(x, y, PointerButton::Primary);
    assert!(ui.press_under_way());
    ui.pointer_release(x, y, PointerButton::Primary);
    assert!(!ui.press_under_way());
    ui.pointer_press(x, y, PointerButton::Primary);
    ui.pointer_leave();
    assert!(!ui.press_under_way());
}

#[test]
fn a_space_held_is_a_press_under_way() {
    let mut ui = focused(&["a"], Keys::Set, "a", "Connect");
    assert!(!ui.press_under_way());
    ui.key(Key::Text(" ".into()));
    assert!(ui.press_under_way());
    ui.release_key(Key::Text(" ".into()));
    assert!(!ui.press_under_way());
}

#[test]
fn a_press_and_a_held_space_act_on_their_own_item_or_on_none() {
    let point = |ui: &Ui, id: WidgetId| {
        let r = ui.widget(id).rect;
        (r.center_x(), r.y + r.h / 2.0)
    };
    for way in WAYS {
        // The pressed item moved away: the one now under the pointer is not clicked.
        let mut old = page(&["a", "b"], Keys::Set);
        let (x, y) = point(&old, button(&old, "a", "Connect"));
        old.pointer_press(x, y, PointerButton::Primary);
        let mut new = again(way, old, &["b", "a"], Keys::Set);
        assert_eq!(
            new.pointer_release(x, y, PointerButton::Primary),
            None,
            "{way}"
        );
        // It stayed: the release clicks it, whatever changed below.
        for (keys, clicked) in [(Keys::Set, true), (Keys::Unset, false)] {
            let mut old = page(&["a"], keys);
            let (x, y) = point(&old, button(&old, "a", "Connect"));
            old.pointer_press(x, y, PointerButton::Primary);
            let mut new = again(way, old, &["a"], keys);
            let same = button(&new, "a", "Connect");
            let event = new.pointer_release(x, y, PointerButton::Primary);
            assert_eq!(event, clicked.then_some(Event::Clicked(same)), "{way}");
        }
        for (items, clicked) in [(&["b", "a"][..], true), (&["b"][..], false)] {
            let mut old = focused(&["a", "b"], Keys::Set, "a", "Connect");
            old.key(Key::Text(" ".into()));
            let mut new = again(way, old, items, Keys::Set);
            let event = new.release_key(Key::Text(" ".into()));
            let same = clicked.then(|| Event::Clicked(button(&new, "a", "Connect")));
            assert_eq!(event, same, "{way} {items:?}");
        }
    }
}

/// A key says which item it is, not what a click does there: a "Connect" that became a switch is
/// not turned off by the end of the press that connected.
#[test]
fn a_press_and_a_held_space_end_where_another_kind_of_control_took_the_place() {
    let view = |kind: Kind| {
        let mut ui = Ui::new("t", Theme::default(), false);
        let id = ui.add(Ui::ROOT, kind);
        ui.set_key(id, "home");
        ui.layout();
        (ui, id)
    };
    let then = |button: bool| match button {
        true => Kind::Button("Connected".into()),
        false => Kind::Switch {
            label: "Connect".into(),
            active: true,
        },
    };
    for clicked in [true, false] {
        let (mut old, id) = view(Kind::Button("Connect".into()));
        old.set_focus(Some(id));
        old.key(Key::Text(" ".into()));
        let (mut new, id) = view(then(clicked));
        new.carry(&old);
        assert_eq!(new.focus(), Some(id), "the focus is on its item");
        let event = new.release_key(Key::Text(" ".into()));
        assert_eq!(event.is_some(), clicked, "Space: {event:?}");
        let (mut old, id) = view(Kind::Button("Connect".into()));
        let r = old.widget(id).rect;
        let (x, y) = (r.x + 4.0, r.y + r.h / 2.0);
        old.pointer_press(x, y, PointerButton::Primary);
        let (mut new, _) = view(then(clicked));
        new.carry(&old);
        let event = new.pointer_release(x, y, PointerButton::Primary);
        assert_eq!(event.is_some(), clicked, "a press: {event:?}");
    }
}

#[test]
fn a_drag_goes_on_from_its_item_and_ends_with_it() {
    for (items, goes_on) in [(&["b", "a"][..], true), (&["b"][..], false)] {
        let mut old = page(&["a", "b"], Keys::Set);
        let r = old.widget(button(&old, "a", "Connect")).rect;
        let (x, y) = (r.center_x(), r.y + r.h / 2.0);
        old.pointer_press(x, y, PointerButton::Primary);
        let far = x + 2.0 * Ui::DRAG_THRESHOLD;
        assert!(matches!(
            old.pointer_motion(far, y),
            Some(Event::DragStarted(_))
        ));
        let mut new = again("swap", old, items, Keys::Set);
        let event = new.pointer_release(-1.0, -1.0, PointerButton::Primary);
        let from = goes_on.then(|| button(&new, "a", "Connect"));
        assert_eq!(event, from.map(|from| Event::DragEnded { from, to: None }));
    }
}

/// A scroll of forty items, three or so of them in view.
fn scrolled(items: &[String]) -> (Ui, WidgetId) {
    let mut ui = Ui::new("Notifications", Theme::default(), false);
    let scroll = ui.scroll(Ui::ROOT, 120.0);
    let list = ui.add(scroll, Kind::Column);
    for item in items {
        let button = ui.add(list, Kind::Button(item.clone()));
        ui.set_key(button, item);
    }
    ui.layout();
    (ui, scroll)
}

#[test]
fn a_scroll_keeps_the_items_it_shows_in_place() {
    let items: Vec<String> = (0..40).map(|n| format!("Item {n}")).collect();
    let find = |ui: &Ui, name: &str| {
        let mut ids = ui.ids();
        ids.find(|&id| called(&ui.widget(id).kind).1 == name)
            .expect("the item")
    };
    let (mut old, scroll) = scrolled(&items);
    old.scroll_by(scroll, 600.0);
    let view = old.widget(scroll).rect;
    let shown = items
        .iter()
        .find(|item| old.widget(find(&old, item)).rect.y >= view.y);
    let shown = shown.expect("an item in view");
    let y = old.widget(find(&old, shown)).rect.y;
    // Three come in above, and one of the first ones goes.
    let mut after: Vec<String> = (0..3).map(|n| format!("New {n}")).collect();
    after.extend(items.iter().skip(1).cloned());
    let (mut new, _) = scrolled(&after);
    new.carry(&old);
    new.layout();
    assert!((new.widget(find(&new, shown)).rect.y - y).abs() < 1.0);
    // At the top it stays at the top, and shows what comes in.
    let (old, _) = scrolled(&items);
    let (mut new, scroll) = scrolled(&after);
    new.carry(&old);
    new.layout();
    assert_eq!(
        new.widget(find(&new, "New 0")).rect.y,
        new.widget(scroll).rect.y
    );
}

#[test]
fn an_open_submenu_stays_open_while_its_item_is_there() {
    let build = |items: &[&str]| {
        let mut ui = Ui::new("Menu", Theme::default(), false);
        let menu = ui.add(Ui::ROOT, Kind::Menu);
        let mut inner = Vec::new();
        for item in items {
            let (entry, page) = ui.submenu(menu, item);
            inner.push((entry, page, ui.add(page, Kind::MenuItem("Mute".into()))));
        }
        ui.layout();
        (ui, inner)
    };
    let (mut old, was) = build(&["Sound", "Screen"]);
    old.set_focus(Some(was[1].0));
    old.key(Key::Enter);
    assert!(old.is_visible(was[1].1), "the submenu is open");
    old.set_focus(Some(was[1].2));
    let (mut new, now) = build(&["Screen", "Sound"]);
    new.carry(&old);
    new.layout();
    assert!(new.is_visible(now[0].1) && !new.is_visible(now[1].1));
    assert_eq!(
        new.focus(),
        Some(now[0].2),
        "its own item, not the other's of that name"
    );
    let (mut new, now) = build(&["Sound"]);
    new.carry(&old);
    new.layout();
    assert!(!new.is_visible(now[0].1));
    assert_eq!(new.focus(), None);
}

#[test]
fn another_view_starts_afresh() {
    // By the root's key.
    let mut old = focused(&["a", "b"], Keys::Set, "a", "Connect");
    old.set_key(Ui::ROOT, "networks");
    let mut new = page(&["a", "b"], Keys::Set);
    new.set_key(Ui::ROOT, "question");
    new.carry(&old);
    assert_eq!((new.focus(), new.place), (None, None));
    // A menu's confirmation, whose button has the name of the action it confirms: the focus is
    // on Cancel, never on the button that acts.
    let menu = |items: &[&str]| {
        let mut ui = Ui::new("Power", Theme::default(), false);
        for item in items {
            ui.add(Ui::ROOT, Kind::Button((*item).into()));
        }
        ui.layout();
        ui
    };
    let mut old = menu(&["Lock", "Power off"]);
    let act = old.widget(Ui::ROOT).children[1];
    old.set_focus(Some(act));
    let mut new = menu(&["Cancel", "Power off"]);
    new.carry_menu(&old);
    assert_eq!((new.focus(), new.place), (None, None));
    // The same menu with keyed items is the same view.
    let old = focused(&["a", "b"], Keys::Set, "b", "Connect");
    let mut new = page(&["b"], Keys::Set);
    new.carry_menu(&old);
    assert_eq!(on(&new).as_deref(), Some("b/Connect"));
    // Without a key nothing tells that a menu is the one whose focused entry went: this one opens
    // with none, and its first takes the focus.
    let mut old = menu(&["Lock", "Power off"]);
    let act = old.widget(Ui::ROOT).children[1];
    old.set_focus(Some(act));
    let mut left = menu(&["Lock"]);
    left.carry(&old);
    assert!(left.place.is_some(), "the entry went");
    let mut new = menu(&["Cancel", "Sleep"]);
    new.carry_menu(&left);
    assert_eq!((new.focus(), new.place), (None, None));
    // A key on the entry that went does, with no item left of those there were: Enter then acts
    // on none.
    let mut left = page(&[], Keys::Set);
    left.carry(&focused(&["a"], Keys::Set, "a", "Connect"));
    let mut new = page(&["b"], Keys::Set);
    new.carry_menu(&left);
    assert!(new.focus().is_none() && new.place.is_some());
}

/// A menu whose one key is on a label that may be hidden, as the battery's and the network's, is
/// known by it while it is hidden too.
#[test]
fn a_hidden_label_with_a_key_tells_the_menu() {
    let menu = |shown: bool| {
        let mut ui = Ui::new("Battery", Theme::default(), false);
        let section = ui.add(Ui::ROOT, Kind::Column);
        let label = ui.add(section, Kind::Label(String::new()));
        ui.set_key(label, "capacity");
        ui.set_visible(section, shown);
        let switch = ui.switch(Ui::ROOT, "Limit", false);
        ui.layout();
        (ui, switch)
    };
    for (was, now) in [(true, false), (false, true), (false, false)] {
        let (mut old, switch) = menu(was);
        old.set_focus(Some(switch));
        let (mut new, switch) = menu(now);
        new.carry_menu(&old);
        assert_eq!(new.focus(), Some(switch), "{was} to {now}");
    }
}

#[test]
fn a_fields_text_is_never_taken_over() {
    let build = |text: &str| {
        let mut ui = Ui::new("Join", Theme::default(), false);
        let form = ui.add(Ui::ROOT, Kind::Column);
        ui.set_key(form, "home");
        let name = ui.field(form, "Name", text);
        let secret = ui.password(form, "Password");
        ui.layout();
        (ui, name, secret)
    };
    let (mut old, name, secret) = build("");
    old.set_focus(Some(name));
    old.key(Key::Text("typed".into()));
    old.set_focus(Some(secret));
    old.key(Key::Text("hunter2".into()));
    let (mut new, name, secret) = build("fresh");
    new.carry(&old);
    new.layout();
    assert_eq!(new.focus(), Some(secret), "the focus alone");
    assert_eq!(new.password_text(secret), Some(""));
    assert_eq!(new.field_text(name).as_deref(), Some("fresh"));
}

#[test]
fn a_surface_whose_focus_went_still_takes_its_keys() {
    for way in WAYS {
        let old = focused(&["a", "b"], Keys::Set, "a", "Connect");
        let mut new = again(way, old, &["b"], Keys::Set);
        let find = new.add_accelerator(AcceleratorScope::Window, Accelerator::char('f').ctrl());
        assert_eq!(new.focus(), None);
        let event = new.press_key(None, Some(Accelerator::char('f').ctrl()));
        assert_eq!(event, Some(Event::Accelerator(find)), "{way}");
        assert_eq!(new.key(Key::Escape), Some(Event::Escape), "{way}");
        // Assistive technologies hear the surface, and no node of the tree that went.
        let update = crate::a11y::tree_update(&new, 1.0);
        assert_eq!(update.focus, crate::a11y::node_id(&new, Ui::ROOT), "{way}");
        assert!(crate::a11y::missing(&new, &update).is_empty());
        // The keyboard that comes back, or a click beside every control, does not move it.
        assert_eq!(crate::focus::on_enter(&new), None, "{way}");
        new.pointer_press(-1.0, -1.0, PointerButton::Primary);
        new.key(Key::Tab);
        assert_eq!(on(&new).as_deref(), Some("b/Connect"), "{way}");
    }
}

/// The fields of a sign-in go, others come and the application says which has the focus, before
/// the layout or, as the greeter's `rebuild_fields`, after it.
#[test]
fn a_refill_that_sets_its_own_focus_has_it() {
    let mut ui = Ui::new("Sign in", Theme::default(), false);
    let row = ui.add(Ui::ROOT, Kind::Row);
    let other = ui.add(Ui::ROOT, Kind::Button("Other user".into()));
    let first = ui.trusted_password(row, "Password");
    ui.layout();
    ui.set_focus(Some(first));
    ui.key(Key::Text("hunter2".into()));
    for name in ["Password", "Code", "User name"] {
        ui.remove_children(row);
        let field = ui.trusted_password(row, name);
        ui.set_visible(other, name == "Code");
        ui.set_focus(Some(field));
        ui.layout();
        assert_eq!(ui.focus(), Some(field), "{name}");
        assert_eq!(ui.password_text(field), Some(""), "{name}");
        assert!(ui.quiet_focus.is_none() && ui.place.is_none() && ui.left.is_empty());
        ui.key(Key::Text("x".into()));
        assert_eq!(ui.password_text(field), Some("x"), "{name}");
    }
    // The greeter's own order: the fields wait for the answer, and `show_card` lays the new ones
    // out before the focus is set.
    for name in ["User name", "Password", "Password", "Code"] {
        let field = ui.widget(row).children[0];
        ui.set_sensitive(field, false);
        ui.remove_children(row);
        let field = ui.trusted_password(row, name);
        ui.set_visible(other, name == "Code");
        ui.layout();
        ui.set_focus(Some(field));
        ui.layout();
        assert_eq!(ui.focus(), Some(field), "{name}");
        assert_eq!(ui.password_text(field), Some(""), "{name}");
        assert!(ui.quiet_focus.is_none() && ui.place.is_none() && ui.left.is_empty());
        ui.key(Key::Text("x".into()));
        assert_eq!(ui.password_text(field), Some("x"), "{name}");
    }
    // A focus elsewhere is not the refill's to move.
    ui.set_visible(other, true);
    ui.set_focus(Some(other));
    ui.remove_children(row);
    ui.trusted_password(row, "Password");
    ui.layout();
    assert_eq!(ui.focus(), Some(other));
}

/// A linear congruential generator: the same run every time.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963);
        ((self.0 >> 33) as usize) % n.max(1)
    }
}

/// Whatever comes, goes and moves, the focus is on the item it was on, or on none when that
/// item went, and Tab always finds a control again.
#[test]
fn items_shuffled_and_removed_at_random_never_hand_the_focus_to_another() {
    const SEED: u64 = 20_261_225;
    println!("seed {SEED}");
    let names: Vec<String> = (0..12).map(|n| format!("n{n}")).collect();
    let mut random = Random(SEED);
    for way in WAYS {
        let mut ui = page(&[&names[0], &names[1]], Keys::Set);
        let mut lost = 0;
        for round in 0..400 {
            let mut items: Vec<&str> = names.iter().map(String::as_str).collect();
            for i in (1..items.len()).rev() {
                items.swap(i, random.below(i + 1));
            }
            items.truncate(random.below(names.len() + 1));
            let before = on(&ui);
            ui = again(way, ui, &items, Keys::Set);
            let after = on(&ui);
            let item = before
                .as_deref()
                .and_then(|b| b.split_once('/'))
                .map(|(item, _)| item);
            let expected = match item {
                Some(item) if !items.contains(&item) => None,
                _ => before.clone(),
            };
            assert_eq!(
                after, expected,
                "seed {SEED}, {way}, round {round}, {items:?}"
            );
            lost += usize::from(before.is_some() && after.is_none());
            if after.is_none() || random.below(3) == 0 {
                ui.key(if random.below(2) == 0 {
                    Key::Tab
                } else {
                    Key::BackTab
                });
                assert!(on(&ui).is_some(), "seed {SEED}, {way}, round {round}");
            }
        }
        assert!(lost > 20, "the rounds lose items: {lost}");
    }
}

/// The accessibility nodes published for `ui`: each once.
fn nodes(ui: &Ui) -> HashSet<NodeId> {
    let update = tree_update(ui, 1.0);
    let ids: HashSet<NodeId> = update.nodes.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids.len(), update.nodes.len(), "a node published twice");
    assert_eq!(update.focus, node_id(ui, ui.focus().unwrap_or(Ui::ROOT)));
    ids
}

fn click(target_node: NodeId) -> ActionRequest {
    ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node,
        data: None,
    }
}

/// An item that is still there keeps its accessibility node, wherever it went; one that comes,
/// or comes back, has a node nothing had.
#[test]
fn an_item_keeps_its_node_and_none_takes_anothers() {
    let names: Vec<String> = (0..8).map(|n| format!("n{n}")).collect();
    let mut random = Random(20_261_226);
    for way in WAYS {
        let mut shown: Vec<&str> = vec![&names[0], &names[1]];
        let mut ui = page(&shown, Keys::Set);
        let mut used = nodes(&ui);
        for round in 0..200 {
            let mut items: Vec<&str> = names.iter().map(String::as_str).collect();
            for i in (1..items.len()).rev() {
                items.swap(i, random.below(i + 1));
            }
            items.truncate(random.below(names.len() + 1));
            let of = |ui: &Ui, item: &str| {
                let connect = button(ui, item, "Connect");
                let row = ui.widget(connect).parent.expect("a row");
                [row, connect, button(ui, item, "Forget")].map(|id| node_id(ui, id))
            };
            let before: Vec<_> = shown.iter().map(|item| (*item, of(&ui, item))).collect();
            ui = again(way, ui, &items, Keys::Set);
            for item in &items {
                let now = of(&ui, item);
                match before.iter().find(|(was, _)| was == item) {
                    Some((_, was)) => assert_eq!(*was, now, "{way}, round {round}, {item}"),
                    None => assert!(
                        now.iter().all(|node| !used.contains(node)),
                        "{way}, round {round}: {item} came with a node already used"
                    ),
                }
            }
            used.extend(nodes(&ui));
            shown = items;
        }
    }
}

/// Two widgets that stand for the same thing have nodes of their own each time, also when one
/// is removed before the other and only one comes back.
#[test]
fn twins_never_have_each_others_nodes() {
    for way in WAYS {
        for (items, keys) in [(["a", "a"], Keys::Unset), (["a", "a"], Keys::Set)] {
            let old = page(&items, keys);
            let rows = old.widget(list_of(&old)).children.clone();
            let was: Vec<NodeId> = rows
                .iter()
                .map(|&row| node_id(&old, old.widget(row).children[1]))
                .collect();
            let new = again(way, old, &[items[1], items[0]], keys);
            for &row in &new.widget(list_of(&new)).children {
                let connect = node_id(&new, new.widget(row).children[1]);
                assert!(!was.contains(&connect), "{way}: a twin's node");
            }
        }
    }
    let mut ui = Ui::new("Twins", Theme::default(), false);
    let columns = [(); 2].map(|()| ui.add(Ui::ROOT, Kind::Column));
    let twins = columns.map(|column| ui.add(column, Kind::Button("Connect".into())));
    ui.layout();
    let was = twins.map(|id| node_id(&ui, id));
    ui.remove_children(columns[0]);
    ui.remove_children(columns[1]);
    let one = ui.add(columns[0], Kind::Button("Connect".into()));
    ui.layout();
    assert!(!was.contains(&node_id(&ui, one)), "which of the two is it");
}

/// Two refills with no layout between are one change: the item keeps the node that was
/// published. A widget that stays keeps its own, whatever comes with the name it had.
#[test]
fn a_node_is_never_on_two_widgets_and_two_refills_are_one_change() {
    let mut ui = page(&["a", "b"], Keys::Set);
    let was = node_id(&ui, button(&ui, "b", "Connect"));
    for items in [&["b"][..], &["c", "b"]] {
        let list = list_of(&ui);
        ui.remove_children(list);
        fill(&mut ui, list, items, Keys::Set);
    }
    ui.layout();
    assert_eq!(node_id(&ui, button(&ui, "b", "Connect")), was);

    let mut ui = Ui::new("Network", Theme::default(), false);
    let above = ui.add(Ui::ROOT, Kind::Button("Connect".into()));
    let column = ui.add(Ui::ROOT, Kind::Column);
    let gone = ui.add(column, Kind::Button("Cancel".into()));
    ui.layout();
    let was = [above, gone].map(|id| node_id(&ui, id));
    ui.remove_children(column);
    ui.set_accessible_name(above, Some("Cancel"));
    let new = ui.add(column, Kind::Button("Connect".into()));
    ui.layout();
    assert_eq!(node_id(&ui, above), was[0], "it stayed");
    assert!(!was.contains(&node_id(&ui, new)), "it is new");
    nodes(&ui);
}

/// An assistive technology that acts on a node it cached reaches the same item, or nothing when
/// that item went or another view took the place of its own.
#[test]
fn an_action_on_a_cached_node_reaches_the_same_item_or_none() {
    for way in WAYS {
        let old = page(&["a", "b", "c"], Keys::Set);
        let cached = |item| node_id(&old, button(&old, item, "Connect"));
        let (gone, moved) = (cached("a"), cached("b"));
        let mut new = again(way, old, &["x", "c", "b"], Keys::Set);
        assert_eq!(new.do_action(&click(gone)), None, "{way}");
        assert_eq!(new.focus(), None, "{way}");
        let b = button(&new, "b", "Connect");
        assert_eq!(
            new.do_action(&click(moved)),
            Some(Event::Clicked(b)),
            "{way}"
        );
    }
    // Another view, put in place without `Ui::carry` or with the key of another.
    let mut old = page(&["a", "b"], Keys::Set);
    old.set_key(Ui::ROOT, "networks");
    let mut question = page(&["a", "b"], Keys::Set);
    question.set_key(Ui::ROOT, "question");
    question.carry(&old);
    question.layout();
    for mut new in [page(&["a", "b"], Keys::Set), question] {
        for (id, _) in tree_update(&old, 1.0).nodes {
            assert_eq!(new.do_action(&click(id)), None);
        }
        assert_eq!(new.focus(), None);
        let shared: Vec<NodeId> = nodes(&old).intersection(&nodes(&new)).copied().collect();
        assert_eq!(shared, [node_id(&new, Ui::ROOT)], "the window alone");
    }
}

/// The nodes under a widget go with it: a field's text and the eye of a password, and the label
/// of a row. No node holds a character of the password.
#[test]
fn the_parts_of_a_widget_follow_its_node() {
    let build = |first: bool| {
        let mut ui = Ui::new("Sign in", Theme::default(), false);
        if first {
            ui.add(Ui::ROOT, Kind::Button("New above".into()));
        }
        let secret = ui.trusted_password(Ui::ROOT, "Password");
        let name = ui.field(Ui::ROOT, "Name", "ada");
        let list = ui.list(Ui::ROOT, "People");
        let row = ui.list_row(list, "Ada");
        ui.set_field_text(secret, "hunter2");
        ui.layout();
        (ui, [secret, name, row])
    };
    let parts = |ui: &Ui, ids: [WidgetId; 3]| ids.map(|id| node(ui, id, 1.0).children().to_vec());
    let (old, ids) = build(false);
    let was = parts(&old, ids);
    assert_eq!(was.clone().map(|parts| parts.len()), [2, 1, 1]);
    let (mut new, ids) = build(true);
    new.carry(&old);
    new.layout();
    assert_eq!(parts(&new, ids), was);
    assert!(was.iter().flatten().all(|part| nodes(&new).contains(part)));
    new.do_action(&click(was[0][1]));
    assert!(new.is_peeking(ids[0]), "the eye cached before the change");
    let tree = format!("{:?}", tree_update(&new, 1.0));
    assert!(!tree.contains("hunter2"));
}

/// A view whose rows have no name, a label that all of them have, a line and a button of their
/// own.
fn notices(items: &[&str]) -> Ui {
    let mut ui = Ui::new("Notices", Theme::default(), false);
    for item in items {
        let row = ui.add(Ui::ROOT, Kind::Row);
        ui.add(row, Kind::Label("Now".into()));
        ui.add(row, Kind::Separator);
        ui.add(row, Kind::Button(format!("Dismiss {item}")));
    }
    ui.layout();
    ui
}

/// The nodes of `ui` in the order of the tree.
fn in_order(ui: &Ui) -> Vec<NodeId> {
    ui.ids().map(|id| node_id(ui, id)).collect()
}

/// As the driver does for a `Ui` put in place through [`crate::Shell::ui_mut`].
#[test]
fn a_view_put_in_place_again_has_the_nodes_it_had_and_nothing_else() {
    for build in [
        || notices(&["a", "b", "c"]),
        || page(&["a", "b"], Keys::Set),
        || rows(&["a", "b", "c"]).0,
    ] {
        let mut old = build();
        let was = in_order(&old);
        let stop = old.ids().find(|&id| old.widget(id).is_focusable());
        old.set_focus(stop);
        let mut new = build();
        new.follow(&old.published());
        assert_eq!(in_order(&new), was);
        assert!(new.focus().is_none(), "the nodes alone");
        nodes(&new);
        // The same `Ui`, whatever changed in it, has them already.
        let published = new.published();
        let extra = new.add(Ui::ROOT, Kind::Button("Extra".into()));
        let before = in_order(&new);
        new.follow(&published);
        assert_eq!(in_order(&new), before);
        assert!(!was.contains(&node_id(&new, extra)));
    }
}

#[test]
fn a_renamed_row_changes_only_its_own_node() {
    let (old, _) = rows(&["a", "b", "c"]);
    let (mut new, list) = rows(&["a", "x", "c"]);
    new.follow(&old.published());
    let (was, now) = (in_order(&old), in_order(&new));
    let renamed = node_id(&new, new.widget(list).children[1]);
    for (was, now) in was.iter().zip(&now) {
        assert_eq!(was != now, *now == renamed, "{was:?} {now:?}");
    }
    assert!(!was.contains(&renamed));
}

#[test]
fn a_view_of_another_key_has_nodes_of_its_own() {
    let mut old = page(&["a", "b"], Keys::Set);
    old.set_key(Ui::ROOT, "networks");
    let mut new = page(&["a", "b"], Keys::Set);
    new.set_key(Ui::ROOT, "question");
    new.follow(&old.published());
    let shared: Vec<NodeId> = nodes(&old).intersection(&nodes(&new)).copied().collect();
    assert_eq!(shared, [node_id(&new, Ui::ROOT)]);
}

/// A label or a container without a name of its own is known by its place among as many. A
/// control is not: the button in the place of the one that went is another item's.
#[test]
fn a_view_put_in_place_gives_no_control_the_node_of_another() {
    let old = page(&["a", "b", "c"], Keys::Set);
    let gone = node_id(&old, button(&old, "a", "Connect"));
    let stays = node_id(&old, button(&old, "b", "Connect"));
    let mut new = page(&["x", "b", "c"], Keys::Set);
    new.follow(&old.published());
    assert_eq!(new.do_action(&click(gone)), None);
    assert_eq!(
        new.do_action(&click(stays)),
        Some(Event::Clicked(button(&new, "b", "Connect")))
    );
    let twins = || {
        let mut ui = Ui::new("Twins", Theme::default(), false);
        for _ in 0..2 {
            ui.add(Ui::ROOT, Kind::Label("Shell".into()));
            ui.add(Ui::ROOT, Kind::Button("Shell".into()));
        }
        ui.layout();
        ui
    };
    let (old, mut new) = (twins(), twins());
    new.follow(&old.published());
    for ((id, was), now) in new.ids().zip(in_order(&old)).zip(in_order(&new)) {
        let acts = matches!(new.widget(id).kind, Kind::Button(_));
        assert_eq!(was != now, acts, "{id:?}");
    }
}

/// A list emptied and filled before its view was put in place is told by what it holds, and an
/// old view emptied in the same turn by what was published of it.
#[test]
fn a_view_goes_on_from_the_tree_published_last() {
    let old = page(&["a", "b"], Keys::Set);
    let was = node_id(&old, button(&old, "b", "Connect"));
    let mut new = page(&["x"], Keys::Set);
    let list = list_of(&new);
    new.remove_children(list);
    fill(&mut new, list, &["b", "x"], Keys::Set);
    new.follow(&old.published());
    new.layout();
    assert_eq!(node_id(&new, button(&new, "b", "Connect")), was);
    let mut old = page(&["a", "b"], Keys::Set);
    let was = node_id(&old, button(&old, "b", "Connect"));
    let list = list_of(&old);
    old.remove_children(list);
    let mut new = page(&["b"], Keys::Set);
    new.follow(&old.published());
    assert_eq!(node_id(&new, button(&new, "b", "Connect")), was);
}
