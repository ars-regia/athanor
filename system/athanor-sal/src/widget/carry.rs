//! What a view drawn again keeps: the focus, the press under way, the scrolled place and the open
//! submenu, on the items they were on.
//!
//! An application draws a view again in one of two ways: a new [`Ui`] takes the place of the old
//! one ([`crate::Shell::replace_ui`], a menu reopened by [`crate::Shell::open_popup`]), or
//! [`Ui::remove_children`] empties a part of it and the application fills it again. Either way
//! the widgets are new, and each is matched to the old one by what it stands for, never by its
//! position: the row under the focus may be another network by then, and Enter would act on it.
//!
//! A widget stands for its key ([`Ui::set_key`]), or else for its kind and name, inside the keys
//! and names of its ancestors; a container without either does not count. A control known by its
//! name alone also stands for the labels beside it, which say whose it is ([`beside`]). Two
//! widgets that stand for the same thing, in the old tree or in the new, stand for nothing.
//!
//! The accessibility nodes go on the same way, and also when the application puts a new `Ui` in
//! place itself, through [`crate::Shell::ui_mut`], which carries nothing else ([`Ui::follow`]).

use super::{Hush, Kind, Mark, Press, Ui, WidgetId, WindowButton};
use crate::a11y::widget_of;
use accesskit::NodeId;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::mem::{discriminant, Discriminant};
use std::time::Instant;

thread_local! {
    /// Of the whole process and not of one `Ui`: each rebuild makes a new one.
    static AMBIGUOUS: Hush = Hush::default();
}

/// Keeps the bytes a value hashes, whole, so that two keys never collide.
#[derive(Default)]
struct Bytes(Vec<u8>);

impl Hasher for Bytes {
    fn write(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn finish(&self) -> u64 {
        self.0.len() as u64
    }
}

/// The word for a widget's kind, and the name it has without [`Ui::set_accessible_name`].
fn called(kind: &Kind) -> (&'static str, &str) {
    match kind {
        Kind::Group(t) => ("group", t),
        Kind::Alert(t) => ("alert", t),
        Kind::Label(t) => ("label", t),
        Kind::Button(t) => ("button", t),
        Kind::Toggle { label, .. } => ("toggle", label),
        Kind::Check { label, .. } => ("check", label),
        Kind::Switch { label, .. } => ("switch", label),
        Kind::Slider(slider) => ("slider", &slider.name),
        Kind::Tile(tile) => ("tile", &tile.title),
        Kind::DropDown(drop) => ("drop-down", &drop.name),
        Kind::IconToggle(toggle) => ("icon toggle", &toggle.label),
        Kind::Shortcut(capture) => ("shortcut", &capture.label),
        Kind::Level(level) => ("level", &level.name),
        Kind::Field(field) => ("field", &field.name),
        Kind::TextArea(field) => ("text area", &field.name),
        Kind::List { name, .. } => ("list", name),
        Kind::ListRow(t) => ("list row", t),
        Kind::ListHeading(t) => ("list heading", t),
        Kind::WindowButton(WindowButton::Minimize) => ("window button", "minimize"),
        Kind::WindowButton(WindowButton::Close) => ("window button", "close"),
        Kind::MenuItem(t) => ("menu item", t),
        // The item that opens a submenu and the title that leaves it have the same label.
        Kind::MenuEntry { label, mark } => match mark {
            Mark::Check(_) => ("menu check", label),
            Mark::Radio(_) => ("menu radio", label),
            Mark::Submenu(_) => ("submenu", label),
            Mark::Back(_) => ("submenu title", label),
        },
        Kind::Tooltip(t) => ("tooltip", t),
        Kind::Image { description, .. } => ("image", description),
        Kind::Picture { description, .. } => ("picture", description),
        Kind::IconButton { label, .. } => ("icon button", label),
        Kind::LabelledButton { label, .. } => ("labelled button", label),
        Kind::TimeEntry(entry) => ("time entry", &entry.label),
        Kind::TimeField(field) => ("time field", &field.name),
        Kind::Arrangement(arrangement) => ("arrangement", &arrangement.name),
        Kind::Output(t) => ("output", t),
        // A day's number stands twice in a month's grid.
        Kind::CalendarCell(_) => ("calendar cell", ""),
        Kind::Column
        | Kind::Row
        | Kind::Scroll { .. }
        | Kind::TitleBar
        | Kind::Menu
        | Kind::Separator
        | Kind::Swatch { .. }
        | Kind::Island { .. }
        | Kind::Inline { .. }
        | Kind::CenterBox
        | Kind::Fixed { .. }
        | Kind::Calendar(_) => ("container", ""),
    }
}

/// One widget of a tree, and what it stands for.
#[derive(Clone)]
struct Item {
    id: WidgetId,
    /// The place of the widget that holds it.
    parent: Option<usize>,
    kind: &'static str,
    /// The keys and names of its ancestors, then its own.
    path: Vec<u8>,
    /// Whether the last of them is its own: without it the path is its ancestor's.
    named: bool,
    /// Whether it has a key of its own.
    key: bool,
    /// Whether it, or an ancestor, has a key.
    keyed: bool,
    /// Whether it is an item of a collection, a list's or a menu's or one with a key of its own,
    /// that takes the focus: the focus passes from one that went to the next.
    member: bool,
    /// Whether an assistive technology acts on it.
    acts: bool,
    shape: Discriminant<Kind>,
    /// Its accessibility node.
    node: NodeId,
}

/// The widgets of a tree in its order, by what they stand for.
#[derive(Clone)]
struct Map {
    items: Vec<Item>,
    /// The item of each path; `None` where several share it.
    once: HashMap<Vec<u8>, Option<usize>>,
}

/// Adds a step to a path, each part with its length first, so that two paths are equal only step
/// by step.
fn step(path: &mut Vec<u8>, what: &str, value: &[u8]) {
    for part in [what.as_bytes(), value] {
        path.extend_from_slice(&part.len().to_ne_bytes());
        path.extend_from_slice(part);
    }
}

/// What the labels say of the controls beside them, for one widget: see [`beside`].
struct Told {
    /// Its text, when it is a label; else the texts of the labels in it, with those of its
    /// containers that are not `apart`.
    labels: Vec<u8>,
    /// Whether its labels say nothing of what is outside it: it is or holds a control, or
    /// scrolls or layers what it holds.
    apart: bool,
    /// Whether it is a [`Kind::Fixed`], where any label may be anything's.
    layers: bool,
}

/// Adds to the path of each control known by its name alone the labels beside it, those of the
/// nearest container around it that has any, up to one with a name: the "Forget" beside "Home" is
/// not the one that takes its place beside "Office". The labels of a widget with a key are not
/// told, since the key says which item it is, but those of a row inside it are: the key may be a
/// section's, and the row one of its items. Nor is a label with a key, as one that counts the
/// minutes. The buttons of a window are the window's, whatever its title.
///
/// shortcut: the labels of a row that holds a control are that control's alone, so that of a row
/// "Home" with a switch and a "Forget" below it the "Forget" passes to the one below "Office";
/// told, the text of every row of a list would change the button below the list. Give the
/// container of both a key.
fn beside(items: &mut [Item], mut told: Vec<Told>) {
    // Children come after their parents.
    for (at, item) in items.iter().enumerate().rev() {
        let Some(own) = told.get_mut(at) else {
            continue;
        };
        let apart = own.apart;
        let labels = if apart || (item.named && item.kind != "label") {
            Vec::new()
        } else {
            std::mem::take(&mut own.labels)
        };
        if let Some(parent) = item.parent.and_then(|parent| told.get_mut(parent)) {
            parent.apart |= apart;
            parent.labels.extend(labels);
        }
    }
    let labels: Vec<Option<&[u8]>> = items
        .iter()
        .map(|item| {
            let alone = matches!(item.kind, "list" | "window button");
            if !item.acts || !item.named || item.key || alone {
                return None;
            }
            let mut around = item.parent;
            loop {
                let (above, own) = around.and_then(|at| Some((items.get(at)?, told.get(at)?)))?;
                if own.layers || above.key {
                    return None;
                }
                if !own.labels.is_empty() {
                    return Some(own.labels.as_slice());
                }
                around = above.parent.filter(|_| !above.named);
            }
        })
        .collect();
    for (item, labels) in items.iter_mut().zip(labels) {
        if let Some(labels) = labels {
            step(&mut item.path, "beside", labels);
        }
    }
}

impl Map {
    fn of(ui: &Ui) -> Self {
        let mut items: Vec<Item> = Vec::with_capacity(ui.widgets.len());
        let mut told: Vec<Told> = Vec::with_capacity(ui.widgets.len());
        let mut stack = vec![(Ui::ROOT, None::<usize>)];
        while let Some((id, parent)) = stack.pop() {
            let Some(widget) = ui.widgets.get(id) else {
                continue;
            };
            let at = items.len();
            stack.extend(widget.children.iter().rev().map(|&child| (child, Some(at))));
            let (kind, name) = called(&widget.kind);
            let name = widget.name.as_deref().unwrap_or(name);
            // A submenu's page is inside the item that opens it, wherever the tree holds it.
            let opener = ui.opener(id);
            let above = opener.map_or(parent, |item| items.iter().position(|i| i.id == item));
            let above = above.and_then(|above| items.get(above));
            let (mut path, inside) = above.map_or((Vec::new(), false), |above| {
                (above.path.clone(), above.keyed)
            });
            // The root's key names the view: see `Ui::carry`.
            let key = widget.key.as_deref().filter(|_| id != Ui::ROOT);
            let own = match key {
                Some(key) => Some(("key", key)),
                None if opener.is_some() => Some(("page", [].as_slice())),
                None => (!name.is_empty()).then_some((kind, name.as_bytes())),
            };
            if let Some((what, value)) = own {
                step(&mut path, what, value);
            }
            let row = matches!(
                widget.kind,
                Kind::ListRow(_) | Kind::MenuItem(_) | Kind::MenuEntry { .. }
            );
            let acts = widget.acts() || matches!(widget.kind, Kind::List { .. });
            let layers = matches!(widget.kind, Kind::Fixed { .. });
            let mut labels = Vec::new();
            if matches!(widget.kind, Kind::Label(_)) && key.is_none() && !name.is_empty() {
                step(&mut labels, kind, name.as_bytes());
            }
            told.push(Told {
                labels,
                apart: acts || layers || matches!(widget.kind, Kind::Scroll { .. }),
                layers,
            });
            items.push(Item {
                id,
                parent,
                kind,
                path,
                named: own.is_some(),
                key: key.is_some(),
                keyed: key.is_some() || inside,
                member: widget.acts() && (key.is_some() || row),
                acts,
                shape: discriminant(&widget.kind),
                node: widget.node,
            });
        }
        beside(&mut items, told);
        let mut once = HashMap::new();
        for (at, item) in items.iter().enumerate().filter(|(_, item)| item.named) {
            let entry = once.entry(item.path.clone());
            entry.and_modify(|one| *one = None).or_insert(Some(at));
        }
        Self { items, once }
    }

    fn at(&self, id: WidgetId) -> Option<usize> {
        self.items.iter().position(|item| item.id == id)
    }

    /// The item of `now` that item `at` of these is: the only one, here and there, that stands
    /// for what it does.
    fn find<'a>(&self, at: usize, now: &'a Self) -> Option<&'a Item> {
        now.items.get(self.find_at(at, now)?)
    }

    /// The place of [`Map::find`]'s item.
    fn find_at(&self, at: usize, now: &Self) -> Option<usize> {
        let item = self.items.get(at).filter(|item| item.named)?;
        let only = |map: &Self| map.once.get(&item.path).copied().flatten();
        only(self)?;
        only(now)
    }

    /// The items of `now` that go on as those of these, for an assistive technology, by place:
    /// the widgets in `stay`, which are in both, as themselves; the others as [`Map::find`] has
    /// them. What cannot be told apart, as a row without a name or two equal labels, goes on in
    /// its order where as many are under the same parent, but for what can be acted on: a
    /// request for an old node must never reach another item.
    fn pairs(&self, now: &Self, stay: &HashSet<WidgetId>) -> Vec<(usize, usize)> {
        let places = now.items.iter().enumerate();
        let here: HashMap<WidgetId, usize> = places.map(|(at, item)| (item.id, at)).collect();
        let mut to: Vec<Option<usize>> = Vec::with_capacity(self.items.len());
        for (at, item) in self.items.iter().enumerate() {
            to.push(if item.id == Ui::ROOT || stay.contains(&item.id) {
                here.get(&item.id).copied()
            } else {
                let new = self.find_at(at, now);
                new.filter(|&new| {
                    now.items
                        .get(new)
                        .is_some_and(|new| !stay.contains(&new.id))
                })
            });
        }
        let taken: HashSet<usize> = to.iter().copied().flatten().collect();
        // What is left under each parent, by what tells it: its shape and its path.
        type Alike<'a> = HashMap<(Discriminant<Kind>, &'a [u8]), Vec<usize>>;
        fn left(map: &Map, done: impl Fn(usize) -> bool) -> HashMap<usize, Alike<'_>> {
            let mut left: HashMap<usize, Alike> = HashMap::new();
            for (at, item) in map.items.iter().enumerate() {
                if let Some(parent) = item.parent.filter(|_| !item.acts && !done(at)) {
                    let alike = left.entry(parent).or_default();
                    let same = alike.entry((item.shape, item.path.as_slice()));
                    same.or_default().push(at);
                }
            }
            left
        }
        let mut old = left(self, |at| to.get(at).is_some_and(Option::is_some));
        let new = left(now, |at| taken.contains(&at));
        // Parents come first, so that a pair decides what is compared under it.
        for at in 0..to.len() {
            let Some(under) = to.get(at).copied().flatten().and_then(|at| new.get(&at)) else {
                continue;
            };
            for (what, old) in old.remove(&at).unwrap_or_default() {
                let new = under.get(&what).filter(|new| new.len() == old.len());
                for (old, new) in old.into_iter().zip(new.into_iter().flatten()) {
                    if let Some(to) = to.get_mut(old) {
                        *to = Some(*new);
                    }
                }
            }
        }
        let pairs = to.into_iter().enumerate();
        pairs.filter_map(|(old, new)| Some((old, new?))).collect()
    }

    /// Why item `at` of these cannot be told in `now`, whether or not it is there. It says the
    /// widget's kind and never its name, which may be private, as a notification's.
    fn ambiguous(&self, at: usize, now: &Self) -> Option<String> {
        let item = self.items.get(at)?;
        let twice = |map: &Self| map.once.get(&item.path) == Some(&None);
        let why = if !item.named {
            "has neither a key nor a name"
        } else if twice(self) || twice(now) {
            "stands for the same thing as another"
        } else {
            return None;
        };
        let kind = item.kind;
        Some(format!(
            "a {kind} in use {why} and counts as gone: give it a key (Ui::set_key)"
        ))
    }

    /// The place in `now` of the gap before item `gap` of these: after the nearest item before
    /// it that is still there, else before the nearest one after it. `keyed` as in [`Place`].
    fn place(&self, gap: usize, now: &Self, keyed: bool) -> Place {
        if let Some(item) = (0..gap).rev().find_map(|at| self.find(at, now)) {
            return Place {
                by: item.id,
                after: true,
                waits: None,
                keyed,
            };
        }
        let next = (gap..self.items.len()).find_map(|at| self.find(at, now));
        Place {
            by: next.map_or(Ui::ROOT, |item| item.id),
            after: false,
            waits: None,
            keyed,
        }
    }
}

/// The place in the tree of a focus whose item is gone or cannot be used now, while no control
/// has the focus: Tab goes to the first stop past it, Shift+Tab to the last one before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    by: WidgetId,
    after: bool,
    /// When `by` is the control that had the focus and is insensitive now: the view drawn again
    /// gives it the focus back, quiet when this is true.
    waits: Option<bool>,
    /// Whether that control had a key, or was in an item that had one.
    keyed: bool,
}

/// Where a scroll was: `nth` of the `of` scrolls that have its path.
#[derive(Clone)]
struct Scrolled {
    path: Vec<u8>,
    nth: usize,
    of: usize,
    offset: f32,
    /// The items it had in view, the focused one first and then those with a key, each with its
    /// distance from the top of the view.
    seen: Vec<(usize, f32)>,
}

/// A scroll to put back once its content is placed: `item` at `y` from the top of its view.
#[derive(Clone, Copy)]
pub(super) struct Rescroll {
    scroll: WidgetId,
    item: WidgetId,
    y: f32,
}

/// What the widgets that go leave to those that take their place, as places in `map`.
#[derive(Clone)]
pub(super) struct Left {
    map: Map,
    focus: Option<usize>,
    quiet: bool,
    /// Whether Space is held on the focus.
    space: bool,
    /// The item the remembered place is before, and whether it is that of a control with a key.
    gap: Option<(usize, bool)>,
    press: Option<(usize, Press)>,
    /// The item whose submenu is open.
    opener: Option<usize>,
    scrolls: Vec<Scrolled>,
}

impl Left {
    fn is_empty(&self) -> bool {
        let at = [
            self.focus,
            self.gap.map(|(at, _)| at),
            self.press.map(|(at, _)| at),
            self.opener,
        ];
        at.iter().all(Option::is_none) && self.scrolls.is_empty()
    }
}

/// The tree of a surface as assistive technologies were last given it, before the application
/// was handed its widgets ([`crate::Shell::ui_mut`]) and could put others in their place.
pub(crate) struct Published {
    /// The `Ui` it was of: [`Ui::instance`].
    of: NodeId,
    view: Option<Vec<u8>>,
    map: Map,
}

/// A widget that the driver remembers from one turn to the next, as the one a menu opened from:
/// its id means nothing in a `Ui` that took the place of its own ([`Ui::held`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Held {
    /// The `Ui` it is of: [`Ui::instance`].
    of: NodeId,
    id: WidgetId,
    node: NodeId,
}

impl Ui {
    /// A number that no other `Ui` of the program has: the node of the widget that stale ids
    /// read, which is in no tree.
    fn instance(&self) -> NodeId {
        self.widgets.dead.node
    }

    /// The tree as it is, to hand its nodes on from ([`Ui::follow`]).
    pub(crate) fn published(&self) -> Published {
        let last = self.left.first().map(|left| left.map.clone());
        Published {
            of: self.instance(),
            view: self.view_key().map(<[u8]>::to_vec),
            map: last.unwrap_or_else(|| Map::of(self)),
        }
    }

    /// Takes over the accessibility nodes of `was`, the tree this one took the place of without
    /// [`Ui::carry`], and nothing else: an assistive technology goes on from the same items, and
    /// hears no new focus on the one it was on. Nothing when this is the same `Ui`, which kept
    /// them, or another view, by the roots' keys.
    pub(crate) fn follow(&mut self, was: &Published) {
        if self.instance() == was.of || self.view_key() != was.view.as_deref() {
            return;
        }
        self.settle();
        self.take_nodes(&was.map, &HashSet::new());
    }

    /// Whether a press of the primary button on a widget, or a held Space, waits for its release.
    /// A view drawn again keeps the point the press was made at, so an application that would
    /// move its controls under it can wait.
    pub fn press_under_way(&self) -> bool {
        self.press.is_some() || self.space_held.is_some()
    }

    /// Widget `id`, to remember while the application may draw its view again.
    pub(crate) fn hold(&self, id: WidgetId) -> Held {
        Held {
            of: self.instance(),
            id,
            node: self.widgets.get(id).map_or(self.instance(), |w| w.node),
        }
    }

    /// Widget `held` of this same `Ui`, unless it was removed; `None` in any other.
    pub(crate) fn own(&self, held: Held) -> Option<WidgetId> {
        (held.of == self.instance() && self.contains(held.id)).then_some(held.id)
    }

    /// The widget that `held` is here: [`Ui::own`] in the `Ui` it was of; in one that took its
    /// place, the one with its accessibility node, which goes on as it. Another view has none.
    pub(crate) fn held(&self, held: Held) -> Option<WidgetId> {
        if held.of == self.instance() {
            return self.own(held);
        }
        widget_of(self, held.node)
    }

    /// Says what widget `id` stands for among all of its view: the network a row shows, say, by
    /// its SSID, the notification of a card, the window of a miniature. When the view is drawn
    /// again ([`crate::Shell::replace_ui`], [`crate::Shell::open_popup`],
    /// [`Ui::remove_children`]) the focus, a press under way and the scrolled place stay on the
    /// widget with the same key, wherever it moved, and on the controls inside it.
    ///
    /// Set it on each item of a collection that changes while it is shown, on the widget that
    /// holds the whole item. Without one a widget is known by its kind and its name, and a control
    /// also by the labels beside it: enough to keep the focus while none of them changes, never a
    /// press or a held Space, which act. So give a key to an item whose text changes, or to the
    /// one label that does, as the time since it came. A label in a row of its own with a control,
    /// inside the item, needs that key even when the item has one: the key may be a section's,
    /// and the row one of its items. Two widgets with the same key under the same ancestors count
    /// as gone, as two with the same name do.
    ///
    /// The key of [`Ui::ROOT`] says which view this is: a list and the question that takes its
    /// place are two, and nothing passes from one to the other. Does nothing when `id` names no
    /// widget of this `Ui`.
    pub fn set_key(&mut self, id: WidgetId, key: impl Hash) {
        let mut bytes = Bytes::default();
        key.hash(&mut bytes);
        if let Some(widget) = self.widgets.get_mut(id) {
            widget.key = Some(bytes.0);
        }
    }

    /// The root's key, which says which view this is.
    fn view_key(&self) -> Option<&[u8]> {
        self.widgets.get(Self::ROOT)?.key.as_deref()
    }

    /// Takes over what the user was doing in `old`, this same view before it was drawn again, by
    /// what its widgets stand for ([`Ui::set_key`]); nothing, when the roots' keys differ.
    /// [`crate::Shell::replace_ui`] calls it.
    ///
    /// The focus stays on the same item while it is shown and sensitive. From an item of a
    /// collection that went it passes to the next one, or else to the previous one. From a
    /// control inside an item that went it goes nowhere: Enter does nothing, and Tab goes on from
    /// that place. So it does from a control that is shown but insensitive, which has the focus
    /// again at the next redraw that finds it sensitive, unless the user moved on. Only a focus
    /// that had no key gives way to the one these widgets were given. A field's text, caret and
    /// selection are never taken over.
    pub fn carry(&mut self, old: &Ui) {
        if self.view_key() != old.view_key() {
            return;
        }
        self.settle();
        let last = old.leave(|_| true);
        let published = old.left.first().unwrap_or(&last);
        self.take_nodes(&published.map, &HashSet::new());
        for left in &old.left {
            self.take_up(left);
        }
        self.take_up(&last);
    }

    /// [`Ui::carry`] for a menu opened where `old` was open, which may be that menu drawn again
    /// or another view, a question say: the roots' keys tell, and without them it is the same
    /// when the focus, or the item it was on that went, or an item that both have, has a key.
    pub(crate) fn carry_menu(&mut self, old: &Ui) {
        let (was, now) = (Map::of(old), Map::of(self));
        let keyed = |at: usize| was.items.get(at).is_some_and(|item| item.keyed);
        let same = old.view_key().is_some()
            || old.place.is_some_and(|place| place.keyed)
            || old.focus.and_then(|focus| was.at(focus)).is_some_and(keyed)
            || (0..was.items.len()).any(|at| keyed(at) && was.find(at, &now).is_some());
        if same {
            self.carry(old);
        }
    }

    /// The item that opens the submenu whose page is `id`.
    fn opener(&self, id: WidgetId) -> Option<WidgetId> {
        let widget = self.widgets.get(id)?;
        if !matches!(widget.kind, Kind::Menu) {
            return None;
        }
        match self.widgets.get(*widget.children.first()?)?.kind {
            Kind::MenuEntry {
                mark: Mark::Back(item),
                ..
            } => Some(item),
            _ => None,
        }
    }

    /// What the widgets for which `gone` is true leave; the scrolls are all those of the tree,
    /// since what changes may be the content of one that stays, as the last layout placed them:
    /// the first removal after it records them.
    fn leave(&self, gone: impl Fn(WidgetId) -> bool) -> Left {
        let map = Map::of(self);
        let focus = self.focus.filter(|&focus| gone(focus));
        let place = self.place.filter(|place| gone(place.by));
        let waits = place.and_then(|place| Some((place.by, place.waits?)));
        let focus = focus.or(waits.map(|(by, _)| by));
        let place = place.filter(|place| place.waits.is_none());
        let press = self.press.filter(|press| gone(press.widget));
        let page = map
            .items
            .iter()
            .map(|item| item.id)
            .find(|&id| gone(id) && self.opener(id).is_some() && self.is_visible(id));
        Left {
            focus: focus.and_then(|focus| map.at(focus)),
            quiet: waits.map_or(self.quiet_focus.is_some(), |(_, quiet)| quiet),
            space: self.space_held.is_some() && self.space_held == self.focus,
            gap: place.and_then(|place| {
                let at = map.at(place.by)?.saturating_add(place.after.into());
                Some((at, place.keyed))
            }),
            press: press.and_then(|press| Some((map.at(press.widget)?, press))),
            opener: page.and_then(|page| map.at(self.opener(page)?)),
            scrolls: if self.left.is_empty() {
                self.scrolled(&map)
            } else {
                Vec::new()
            },
            map,
        }
    }

    fn scrolled(&self, map: &Map) -> Vec<Scrolled> {
        let mut out = Vec::new();
        for item in &map.items {
            let Some(widget) = self.widgets.get(item.id) else {
                continue;
            };
            let Kind::Scroll { offset, .. } = widget.kind else {
                continue;
            };
            // One at the top stays at the top, whatever comes in there.
            if offset <= 0.0 {
                continue;
            }
            let view = widget.rect;
            // How far down the view `id` is, for a widget in view.
            let seen = |id: WidgetId| {
                let r = self.widgets.get(id)?.rect;
                let inside = std::iter::successors(Some(id), |&w| self.widgets.get(w)?.parent)
                    .skip(1)
                    .any(|w| w == item.id);
                (inside && self.is_visible(id) && r.bottom() > view.y && r.y < view.bottom())
                    .then_some(r.y - view.y)
            };
            let focused = self
                .focus
                .and_then(|focus| Some((map.at(focus)?, seen(focus)?)));
            let keyed = map
                .items
                .iter()
                .enumerate()
                .filter(|(_, i)| i.keyed && i.named);
            let same = self.scrolls(map, &item.path);
            out.push(Scrolled {
                path: item.path.clone(),
                nth: same.iter().take_while(|&&id| id != item.id).count(),
                of: same.len(),
                offset,
                seen: focused
                    .into_iter()
                    .chain(keyed.filter_map(|(at, i)| Some((at, seen(i.id)?))))
                    .collect(),
            });
        }
        out
    }

    /// The scrolls whose path is `path`, in the order of the tree.
    fn scrolls(&self, map: &Map, path: &[u8]) -> Vec<WidgetId> {
        let items = map.items.iter().filter(|item| item.path == path);
        let scroll = |id| {
            matches!(
                self.widgets.get(id).map(|w| &w.kind),
                Some(Kind::Scroll { .. })
            )
        };
        items.map(|item| item.id).filter(|&id| scroll(id)).collect()
    }

    /// Records, for the next [`Ui::layout`], what the widgets that [`Ui::remove_children`] is
    /// about to remove leave, and takes the focus and the press off them.
    pub(super) fn part(&mut self, gone: impl Fn(WidgetId) -> bool) {
        let left = self.leave(gone);
        if left.focus.is_some() {
            self.move_focus(None);
        }
        if left.gap.is_some() {
            self.place = None;
        }
        if left.press.is_some() {
            self.press = None;
        }
        // The first holds the nodes of the last tree published. The others must not pile up when
        // one removal follows another with no layout between.
        if self.left.is_empty() || !left.is_empty() {
            self.left.push(left);
        }
    }

    /// Gives the widgets added since [`Ui::remove_children`] what those it removed left.
    pub(super) fn settle(&mut self) {
        let all = std::mem::take(&mut self.left);
        if let Some(Left { map, .. }) = all.first() {
            let ids = map.items.iter().map(|item| item.id);
            let stay = ids.filter(|&id| self.widgets.contains(id)).collect();
            self.take_nodes(map, &stay);
        }
        for left in &all {
            self.take_up(left);
        }
    }

    /// Gives each widget that goes on as an item of `was`, the last tree published, that item's
    /// accessibility node, so that an assistive technology follows it ([`Map::pairs`]). The
    /// widgets of `was` in `stay` are still here, and keep their own.
    fn take_nodes(&mut self, was: &Map, stay: &HashSet<WidgetId>) {
        let now = Map::of(self);
        for (old, new) in was.pairs(&now, stay) {
            let new = now.items.get(new).map(|new| new.id);
            let widget = new.and_then(|new| self.widgets.get_mut(new));
            if let Some((widget, old)) = widget.zip(was.items.get(old)) {
                widget.node = old.node;
            }
        }
    }

    /// Forgets the remembered place and the focus and the press that [`Ui::remove_children`] left
    /// to settle: the application or the user chose the focus.
    pub(super) fn decide_focus(&mut self) {
        self.place = None;
        for left in &mut self.left {
            (left.focus, left.gap, left.press) = (None, None, None);
        }
    }

    fn take_up(&mut self, left: &Left) {
        let now = Map::of(self);
        self.reopen(left, &now);
        for was in &left.scrolls {
            let same = self.scrolls(&now, &was.path);
            let Some(&scroll) = same.get(was.nth).filter(|_| same.len() == was.of) else {
                continue;
            };
            let kind = self.widgets.get_mut(scroll).map(|w| &mut w.kind);
            if let Some(Kind::Scroll { offset, .. }) = kind {
                *offset = was.offset;
            }
            let mut seen = was.seen.iter();
            let item = seen.find_map(|&(at, y)| Some((left.map.find(at, &now)?.id, y)));
            self.rescrolls
                .extend(item.map(|(item, y)| Rescroll { scroll, item, y }));
        }
        if let Some((at, press)) = left.press {
            // A press in a field selects its text, which is not taken over.
            let types = |id| {
                let kind = self.widgets.get(id).map(|w| &w.kind);
                matches!(kind, Some(Kind::Field(_) | Kind::TextArea(_)))
            };
            let to = self
                .same(left, at, &now)
                .filter(|&(id, acts)| acts && !types(id));
            self.press = to.map(|(widget, _)| Press { widget, ..press });
        }
        if let Some((gap, keyed)) = left.gap {
            self.move_focus(None);
            self.place = Some(left.map.place(gap, &now, keyed));
        }
        if let Some(at) = left.focus {
            self.take_focus(left, at, &now);
        }
    }

    fn take_focus(&mut self, left: &Left, at: usize, now: &Map) {
        let Some(lost) = left.map.items.get(at) else {
            return;
        };
        if let Some((id, acts)) = self.same(left, at, now) {
            self.move_focus(Some(id));
            self.quiet_focus = left.quiet.then_some(id);
            self.space_held = (left.space && acts).then_some(id);
            return;
        }
        // Still there, for the person to see, and not to be used for now.
        let still = left.map.find(at, now).filter(|item| {
            let acts = self.widgets.get(item.id).is_some_and(|w| w.acts());
            acts && self.is_visible(item.id)
        });
        // The next item of its collection, else the previous one.
        let after = (at..left.map.items.len()).skip(1);
        let around = after.chain((0..at).rev());
        let went = lost.member && still.is_none();
        let next = around.filter(|_| went).find_map(|at| {
            let sibling = left.map.items.get(at)?;
            let item = left.map.find(at, now)?;
            let member = sibling.member && sibling.parent == lost.parent && item.member;
            (member && self.takes_focus(item.id)).then_some(item.id)
        });
        if let Some(id) = next {
            self.move_focus(Some(id));
            self.quiet_focus = left.quiet.then_some(id);
            self.revealed = Some(id);
        } else if lost.keyed || !self.focus.is_some_and(|focus| self.takes_focus(focus)) {
            self.move_focus(None);
            self.place = Some(match still {
                Some(item) => Place {
                    by: item.id,
                    after: false,
                    waits: Some(left.quiet),
                    keyed: lost.keyed,
                },
                None => left.map.place(at, now, lost.keyed),
            });
        }
    }

    /// The widget that item `at` of `left` is now, if it can be used, and whether a press or a held
    /// Space, which act, may pass to it: a key says that it is the item, and it is a control of
    /// the same kind, so that the release does what the press was for.
    fn same(&self, left: &Left, at: usize, now: &Map) -> Option<(WidgetId, bool)> {
        if let Some(why) = left.map.ambiguous(at, now) {
            AMBIGUOUS.with(|hush| {
                if hush.due(Instant::now()).is_some() {
                    // systemd reads the prefix of a line of standard error as its priority, debug.
                    eprintln!("<7>athanor-sal: {why}");
                }
            });
        }
        let item = left.map.find(at, now)?;
        let kind = left.map.items.get(at).map(|was| was.kind);
        let acts = item.keyed && kind == Some(item.kind);
        self.takes_focus(item.id).then_some((item.id, acts))
    }

    fn takes_focus(&self, id: WidgetId) -> bool {
        let focusable = self.widgets.get(id).is_some_and(|w| w.is_focusable());
        focusable && self.is_visible(id) && self.is_sensitive(id)
    }

    /// Shows the page of the submenu that was open, if the item that opens it is still there.
    fn reopen(&mut self, left: &Left, now: &Map) {
        let Some(item) = left.opener.and_then(|at| left.map.find(at, now)) else {
            return;
        };
        let Some(&Kind::MenuEntry {
            mark: Mark::Submenu(page),
            ..
        }) = self.widgets.get(item.id).map(|w| &w.kind)
        else {
            return;
        };
        let parent = self.widgets.get(page).and_then(|w| w.parent);
        let Some(parent) = parent.and_then(|parent| self.widgets.get(parent)) else {
            return;
        };
        for menu in parent.children.clone() {
            let widget = self.widgets.get_mut(menu);
            if let Some(widget) = widget.filter(|w| matches!(w.kind, Kind::Menu)) {
                widget.visible = menu == page;
            }
        }
    }

    /// Puts the scrolls back once the widgets are placed.
    pub(super) fn rescroll(&mut self) {
        for Rescroll { scroll, item, y } in std::mem::take(&mut self.rescrolls) {
            let top = |id| self.widgets.get(id).map(|w| w.rect.y);
            if let (Some(item), Some(view)) = (top(item), top(scroll)) {
                self.scroll_by(scroll, item - view - y);
            }
        }
        if let Some(id) = self.revealed.take().filter(|&id| self.focus == Some(id)) {
            self.reveal(id);
        }
    }

    /// The stop of `chain`, which follows the order of the tree, that Tab goes to from the
    /// remembered place, or Shift+Tab when `backwards`; `None` when no place is remembered.
    pub(crate) fn stop_at_place(&self, chain: &[WidgetId], backwards: bool) -> Option<WidgetId> {
        let place = self.place?;
        let tree: Vec<WidgetId> = self.ids().collect();
        let position = |id: WidgetId| tree.iter().position(|&w| w == id);
        let by = position(place.by)?;
        let past =
            |id: &&WidgetId| position(**id).is_some_and(|at| at > by || (at == by && !place.after));
        let stop = if backwards {
            chain.iter().rev().find(|id| !past(id)).or(chain.last())
        } else {
            chain.iter().find(past).or(chain.first())
        };
        stop.copied()
    }
}

#[cfg(test)]
mod tests;
