//! Keyboard (doc_settings.md SE15): the layouts, the compose key and the repeat of the user's
//! `xkb_config`, written through `athanor_sulphur_client::keyboard::write` alone; the keyboard
//! the login screen uses, which localed's `SetX11Keyboard` takes; and the shortcuts of
//! `bindings.toml`, listed by `shortcuts::list`, with a new binding checked against the bindings
//! in force by `athanor-settings-core` before `shortcuts::rebind` writes it. Rows whose writer is
//! not shipped are absent (maintainer decision, 2026-12-09): the input sources have no writer
//! and no `athanor-ime.service` (LN15), so the page has no row for them. A shortcut can be
//! reassigned and removed; a new one with a command of its own is not offered yet.

use std::cell::RefCell;
use std::rc::Rc;

use athanor_sal::{Event, KeyModifiers, Kind, Shortcut, Ui, WidgetId};
use athanor_settings_core::shortcuts::{
    bindings_from, check_new, check_remove, holder_name, identity, Binding, Combo, Refusal,
};
use athanor_sulphur_client::keyboard::{
    self, AvailableLayout, Layout, XkbLayouts, REPEAT_DELAY, REPEAT_RATE,
};
use athanor_sulphur_client::shortcuts::{self, Listed, Origin};
use athanor_sulphur_client::store::{self, Store};
use glib::variant::ToVariant;
use toml::{Table, Value};

use super::{not_saved, Bind, Bound, Ctx, Notifier, Page, RowSpec};
use crate::i18n::tr;
use crate::row;

const PAGE: &str = "keyboard";
/// The step of the repeat delay slider, in milliseconds.
const DELAY_STEP: f64 = 50.0;
/// At most this many layouts, as LN9 and `keyboard::write` hold.
pub const MAX_LAYOUTS: usize = 4;
/// The keys the compose key can be, as `compose:<key>` of `evdev.xml`.
const COMPOSE: [&str; 6] = ["ralt", "menu", "rctrl", "rwin", "caps", "prsc"];

const LOCALED: &str = "org.freedesktop.locale1";
const LOCALED_PATH: &str = "/org/freedesktop/locale1";
/// How long `SetX11Keyboard` waits, polkit's password prompt included: as long as a person
/// needs to answer, as athanor-services' logind calls wait.
const INTERACTIVE_TIMEOUT_MS: i32 = 300_000;

/// What a control of the page does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    /// The drop-down of the layout at this place.
    Layout(usize),
    /// The drop-down that adds a layout.
    AddLayout,
    RemoveLayout(usize),
    Compose,
    Delay,
    Rate,
    /// Calls localed.
    System,
    /// The capture of the shortcut at this place of the list.
    Capture(usize),
    RemoveShortcut(usize),
}

/// The row a refusal is shown on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Slot {
    Layouts,
    Compose,
    Delay,
    Rate,
    Shortcut(usize),
}

impl Bind for Control {
    type Slot = Slot;

    /// Every control of the layouts shows a refusal on each of their rows; the system keyboard
    /// shows localed's answer, not a refusal of the record.
    fn slot(self) -> Option<Slot> {
        match self {
            Control::Layout(_) | Control::AddLayout | Control::RemoveLayout(_) => {
                Some(Slot::Layouts)
            }
            Control::Compose => Some(Slot::Compose),
            Control::Delay => Some(Slot::Delay),
            Control::Rate => Some(Slot::Rate),
            Control::System => None,
            Control::Capture(at) | Control::RemoveShortcut(at) => Some(Slot::Shortcut(at)),
        }
    }
}

/// The keymap localed is given: the layouts, the variants and the options, each joined as it
/// takes them.
type Keymap = (String, String, String);

fn keymap_of(xkb: &XkbLayouts) -> Keymap {
    let join =
        |part: fn(&Layout) -> &str| xkb.layouts.iter().map(part).collect::<Vec<_>>().join(",");
    (
        join(|l| &l.layout),
        join(|l| &l.variant),
        xkb.options.clone(),
    )
}

/// What localed answered the last call, for the keymap it was given: an answer is shown only
/// while the record still holds that keymap, so a change of the layouts or the options after it
/// shows the row as before any call.
#[derive(Clone, Debug, PartialEq)]
enum Sent {
    Idle,
    Waiting,
    Done(Keymap),
    /// With its reason, and whether `refusal` has given it.
    Refused(Keymap, String, bool),
}

/// A layout or a variant `evdev.xml` offers: the codes the record holds and the words.
#[derive(Clone, Debug, PartialEq)]
struct Choice {
    layout: String,
    variant: String,
    text: String,
}

impl Choice {
    fn stored(&self) -> Layout {
        Layout {
            layout: self.layout.clone(),
            variant: self.variant.clone(),
        }
    }
}

/// The Keyboard page, on the user's stores and the system bus.
pub fn new() -> Box<dyn Page> {
    Box::new(Keyboard::new(None))
}

/// The page of SE15.
pub struct Keyboard {
    store: Result<Store, store::Error>,
    /// The system bus, once a call is made; a test lends its own.
    bus: Option<gio::DBusConnection>,
    sent: Rc<RefCell<Sent>>,
    /// What `evdev.xml` offers, read at the first draw that can and kept: the file is the
    /// image's, and does not change while Settings runs.
    offered: Option<Vec<AvailableLayout>>,
    /// The drop-down's entries as drawn last: the offered, then a stored layout it lacks.
    choices: Vec<Choice>,
    compose: Vec<String>,
    /// The bindings in force as drawn last, and what the conflict check takes of them.
    listing: Vec<Listed>,
    bindings: Vec<Binding>,
    /// Each row's action and keys, in the order first drawn: a reassignment moves a binding in
    /// the listing, and its row keeps its place among those of one action.
    rows: Vec<(String, String)>,
    /// The controls drawn, what each does, and the last writes refused, each shown on its row
    /// until a write succeeds or, once spoken, another is refused or the page is left.
    bound: Bound<Control>,
}

impl Keyboard {
    /// The page, with `bus` for localed in place of the system bus.
    pub fn new(bus: Option<gio::DBusConnection>) -> Self {
        Self {
            store: Store::from_env(),
            bus,
            sent: Rc::new(RefCell::new(Sent::Idle)),
            offered: None,
            choices: Vec::new(),
            compose: Vec::new(),
            listing: Vec::new(),
            bindings: Vec::new(),
            rows: Vec::new(),
            bound: Bound::default(),
        }
    }

    /// A group of the page under its heading.
    fn group(ctx: &Ctx, ui: &mut Ui, parent: WidgetId, name: &str) -> WidgetId {
        let group = ui.add(parent, Kind::Group(name.to_owned()));
        row::heading(ui, group, ctx.look, name);
        group
    }

    /// Where a row's controls go: the row itself for one, a column at its end for two, one
    /// under the other. A row's cells are as wide as its widest, so two controls beside the title
    /// would make the page wider than half of a 1280-pixel output, and the window wider than it
    /// at scale 1.5. In the column the two are as wide as the cell, a control's gap apart.
    fn controls_cell(ctx: &Ctx, ui: &mut Ui, frame: WidgetId, two: bool) -> WidgetId {
        if !two {
            return frame;
        }
        let column = row::column(ui, frame);
        ui.set_spacing(column, Some(ctx.look.theme.gap));
        column
    }

    /// A line of the page's own, in the note's ink.
    fn note_line(ctx: &Ctx, ui: &mut Ui, parent: WidgetId, text: String) {
        let label = ui.add(parent, Kind::Label(text));
        ctx.look.note(ui, label);
    }

    /// The entries of the layout drop-downs: every layout and variant `evdev.xml` offers, then
    /// the layouts the record holds that it does not.
    fn choices_for(&self, xkb: &XkbLayouts) -> Vec<Choice> {
        let mut choices = Vec::new();
        for layout in self.offered.iter().flatten() {
            choices.push(Choice {
                layout: layout.name.clone(),
                variant: String::new(),
                text: layout.description.clone(),
            });
            for variant in &layout.variants {
                choices.push(Choice {
                    layout: layout.name.clone(),
                    variant: variant.name.clone(),
                    text: variant.description.clone(),
                });
            }
        }
        for stored in &xkb.layouts {
            if !choices.iter().any(|choice| choice.stored() == *stored) {
                let text = match stored.variant.as_str() {
                    "" => stored.layout.clone(),
                    variant => format!("{}({variant})", stored.layout),
                };
                choices.push(Choice {
                    layout: stored.layout.clone(),
                    variant: stored.variant.clone(),
                    text,
                });
            }
        }
        choices
    }

    fn layouts(&mut self, ctx: &Ctx, ui: &mut Ui, body: WidgetId, xkb: &XkbLayouts) {
        let group = Self::group(ctx, ui, body, &tr("Layouts"));
        if self.offered.is_none() {
            match keyboard::available() {
                Ok(offered) => self.offered = Some(offered),
                Err(error) => {
                    tracing::warn!(%error, "the layouts evdev.xml offers are not listed");
                    let text = tr("The layouts cannot be listed: {}").replacen(
                        "{}",
                        &error.to_string(),
                        1,
                    );
                    Self::note_line(ctx, ui, group, text);
                    return;
                }
            }
        }
        self.choices = self.choices_for(xkb);
        let texts: Vec<&str> = self
            .choices
            .iter()
            .map(|choice| choice.text.as_str())
            .collect();
        let many = xkb.layouts.len() > 1;
        for (at, stored) in xkb.layouts.iter().enumerate() {
            let chosen = self
                .choices
                .iter()
                .position(|choice| choice.stored() == *stored);
            let title = tr("Layout {}").replacen("{}", &at.saturating_add(1).to_string(), 1);
            let note = self.bound.note(Control::Layout(at), String::new());
            let frame = row::row_frame(ui, group, ctx.look, &title, Some(&note));
            let cell = row::drop_down_cell(ui, ctx.look, frame, &texts);
            let controls = Self::controls_cell(ctx, ui, cell, many);
            let drop = ui.drop_down(controls, &title, &texts, chosen.unwrap_or_default());
            ui.set_fill(drop, true);
            self.bound.push(drop, Control::Layout(at));
            if many {
                let remove = ui.add(controls, Kind::Button(tr("Remove")));
                ui.set_fill(remove, true);
                ui.set_description(remove, Some(&title));
                // The title is the layout's place: the key keeps the focus on the same layout.
                ui.set_key(remove, ("remove layout", &stored.layout, &stored.variant));
                self.bound.push(remove, Control::RemoveLayout(at));
            }
        }
        if xkb.layouts.len() < MAX_LAYOUTS {
            let mut items = vec![tr("Choose a layout")];
            items.extend(texts.iter().map(|text| (*text).to_owned()));
            let items: Vec<&str> = items.iter().map(String::as_str).collect();
            let row = RowSpec {
                control: Control::AddLayout,
                title: &tr("Add a layout"),
                note: String::new(),
            };
            self.bound.drop_down(ui, group, ctx.look, row, &items, 0);
        }
    }

    fn typing(&mut self, ctx: &Ctx, ui: &mut Ui, body: WidgetId, xkb: &XkbLayouts) {
        let group = Self::group(ctx, ui, body, &tr("Typing"));
        self.compose = vec![String::new()];
        self.compose
            .extend(COMPOSE.iter().map(|key| (*key).to_owned()));
        let stored = xkb.compose().unwrap_or_default().to_owned();
        if !self.compose.contains(&stored) {
            self.compose.push(stored.clone());
        }
        let names = [
            ("", tr("None")),
            ("ralt", tr("Right Alt")),
            ("menu", tr("Menu")),
            ("rctrl", tr("Right Ctrl")),
            ("rwin", tr("Right Super")),
            ("caps", tr("Caps Lock")),
            ("prsc", tr("Print Screen")),
        ];
        let items: Vec<String> = self
            .compose
            .iter()
            .map(|key| {
                names
                    .iter()
                    .find(|(code, _)| code == key)
                    .map_or_else(|| key.clone(), |(_, name)| name.clone())
            })
            .collect();
        let items: Vec<&str> = items.iter().map(String::as_str).collect();
        let at = self
            .compose
            .iter()
            .position(|key| *key == stored)
            .unwrap_or_default();
        let row = RowSpec {
            control: Control::Compose,
            title: &tr("Compose key"),
            note: tr("Press it, then two keys, for a character such as é"),
        };
        self.bound.drop_down(ui, group, ctx.look, row, &items, at);

        let (min, max) = (
            f64::from(*REPEAT_DELAY.start()),
            f64::from(*REPEAT_DELAY.end()),
        );
        let note = self.bound.note(Control::Delay, tr("In milliseconds"));
        let value = f64::from(xkb.repeat_delay).clamp(min, max);
        let added = row::slider(
            ui,
            group,
            ctx.look,
            &tr("Repeat delay"),
            Some(&note),
            min,
            max,
            DELAY_STEP,
            value,
        );
        if let Some(id) = added {
            self.bound.push(id, Control::Delay);
        }
        let (min, max) = (
            f64::from(*REPEAT_RATE.start()),
            f64::from(*REPEAT_RATE.end()),
        );
        let note = self.bound.note(Control::Rate, tr("Repeats per second"));
        let value = f64::from(xkb.repeat_rate).clamp(min, max);
        let added = row::slider(
            ui,
            group,
            ctx.look,
            &tr("Repeat rate"),
            Some(&note),
            min,
            max,
            1.0,
            value,
        );
        if let Some(id) = added {
            self.bound.push(id, Control::Rate);
        }
    }

    /// The row that gives the login screen these layouts.
    fn system(&mut self, ctx: &Ctx, ui: &mut Ui, body: WidgetId, xkb: &XkbLayouts) {
        let group = Self::group(ctx, ui, body, &tr("Login screen"));
        let held = keymap_of(xkb);
        let note = match &*self.sent.borrow() {
            Sent::Waiting => tr("Waiting for the system"),
            Sent::Done(sent) if *sent == held => tr("Sent to the system"),
            Sent::Refused(sent, error, _) if *sent == held => not_saved(error),
            _ => tr("Use these layouts and options when you sign in"),
        };
        let id = row::button(
            ui,
            group,
            ctx.look,
            &tr("System keyboard"),
            Some(&note),
            &tr("Apply"),
        );
        self.bound.push(id, Control::System);
    }

    fn shortcuts(&mut self, ctx: &Ctx, ui: &mut Ui, body: WidgetId) {
        let group = Self::group(ctx, ui, body, &tr("Shortcuts"));
        let read = match &self.store {
            Ok(store) => shortcuts::list(store).map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        let listing = match read {
            Ok(listing) => listing,
            Err(error) => {
                tracing::error!(%error, "the shortcuts are not shown");
                let text = tr("The shortcuts cannot be read: {}").replacen("{}", &error, 1);
                Self::note_line(ctx, ui, group, text);
                return;
            }
        };
        self.bindings = bindings_from(&listing);
        self.listing = listing.bindings;
        for (at, listed) in self.listing.iter().enumerate() {
            let title = holder_name(listed);
            let note = self.bound.error(Control::Capture(at));
            let frame = row::row_frame(ui, group, ctx.look, &title, note);
            if listed.protected {
                // A key no binding takes: shown, not offered.
                ui.add(frame, Kind::Label(listed.keys().to_owned()));
                continue;
            }
            let removable = check_remove(&self.bindings, &identity(listed)).is_ok();
            let controls = Self::controls_cell(ctx, ui, frame, removable);
            let capture = ui.shortcut_capture(
                controls,
                listed.keys(),
                &tr("Press the new shortcut"),
                Some(shortcut_of(listed.keys())),
            );
            ui.set_fill(capture, true);
            ui.set_description(capture, Some(&title));
            // Keyed by what the binding does, which a reassignment keeps, and its place among
            // those that do the same: the focus stays with this one.
            let action = identity(listed);
            let row = (action.clone(), listed.keys().to_owned());
            if !self.rows.contains(&row) {
                self.rows.push(row.clone());
            }
            let nth = self
                .rows
                .iter()
                .take_while(|held| **held != row)
                .filter(|held| held.0 == action)
                .count();
            ui.set_key(capture, ("shortcut", action.clone(), nth));
            self.bound.push(capture, Control::Capture(at));
            if removable {
                let remove = ui.add(controls, Kind::Button(tr("Remove")));
                ui.set_fill(remove, true);
                ui.set_description(remove, Some(&title));
                ui.set_key(remove, ("remove shortcut", action, nth));
                self.bound.push(remove, Control::RemoveShortcut(at));
            }
        }
    }

    /// Rewrites the user's record: `change` is applied to what it holds, and the result written
    /// through the client. A refusal is shown on `control`'s row; a write that succeeds clears it.
    fn update(
        &mut self,
        ctx: &Ctx,
        control: Control,
        redraw: bool,
        change: impl FnOnce(&mut XkbLayouts),
    ) {
        let written = keyboard::read()
            .map_err(|error| error.to_string())
            .and_then(|mut xkb| {
                change(&mut xkb);
                keyboard::write(&xkb).map_err(|error| error.to_string())
            });
        match written {
            Ok(()) => {
                if self.bound.saved() || redraw {
                    ctx.dirty.notify();
                }
            }
            Err(error) => {
                tracing::error!(%error, "cannot write the keyboard settings");
                self.bound.refuse(control, error);
                // Drawn again from the record, so the control shows what holds, with the error.
                ctx.dirty.notify();
            }
        }
    }

    /// Gives localed the layouts, variants and options the record holds.
    fn call_localed(&mut self, ctx: &Ctx) {
        // One call at a time: a click while localed has not answered is not a second call.
        if *self.sent.borrow() == Sent::Waiting {
            return;
        }
        // A record that cannot be read sends nothing; the page's draw shows why in place of the
        // row, and no refusal is kept to outlive the failure on a later draw that reads it.
        let keymap = match keyboard::read() {
            Ok(xkb) => keymap_of(&xkb),
            Err(error) => {
                tracing::error!(%error, "the system keyboard is not sent");
                ctx.dirty.notify();
                return;
            }
        };
        *self.sent.borrow_mut() = Sent::Waiting;
        ctx.dirty.notify();
        let (sent, dirty) = (self.sent.clone(), ctx.dirty.clone());
        match &self.bus {
            Some(bus) => set_x11_keyboard(bus, keymap, sent, dirty),
            None => gio::bus_get(
                gio::BusType::System,
                gio::Cancellable::NONE,
                move |bus| match bus {
                    Ok(bus) => set_x11_keyboard(&bus, keymap, sent, dirty),
                    Err(error) => answered(&sent, &dirty, keymap, Err(error)),
                },
            ),
        }
    }

    /// Binds `shortcut` to the action of the binding at `at`, the keys checked against the
    /// bindings in force first; the old keys are disabled, or unbound where the user's own.
    pub fn assign(&mut self, ctx: &Ctx, at: usize, shortcut: &Shortcut) {
        let Some(listed) = self.listing.get(at) else {
            return;
        };
        let row = (identity(listed), listed.keys().to_owned());
        match self.reassign(listed, shortcut) {
            Ok(written) => {
                if let Some(keys) = written {
                    // A removed binding of the action may still hold the new keys: the two
                    // entries swap, so that none is there twice.
                    let taken = (row.0.clone(), keys.clone());
                    for held in &mut self.rows {
                        if *held == row {
                            held.1.clone_from(&keys);
                        } else if *held == taken {
                            held.1.clone_from(&row.1);
                        }
                    }
                }
                self.bound.saved();
            }
            Err(error) => {
                tracing::warn!(%error, "a shortcut is not saved");
                self.bound.refuse(Control::Capture(at), error);
            }
        }
        // Drawn again from the file: the list, or the capture, shows what holds.
        ctx.dirty.notify();
    }

    /// The keys written, `None` when the binding already holds them.
    fn reassign(&self, listed: &Listed, shortcut: &Shortcut) -> Result<Option<String>, String> {
        let keys = keys_of(shortcut)
            .ok_or_else(|| tr("A shortcut needs a key besides Super, Ctrl, Alt or Shift"))?;
        let combo = Combo::from_keys(&keys)
            .ok_or_else(|| tr("{} is not a shortcut").replacen("{}", &keys, 1))?;
        check_new(&self.bindings, &identity(listed), &combo).map_err(|refusal| match refusal {
            Refusal::Taken(holder) | Refusal::Protected(holder) => tr("{} is used by {}")
                .replacen("{}", &keys, 1)
                .replacen("{}", &holder, 1),
        })?;
        if Combo::from_keys(listed.keys()).as_ref() == Some(&combo) {
            return Ok(None);
        }
        let store = self.store.as_ref().map_err(ToString::to_string)?;
        let mut table = listed.binding.clone();
        table.insert("keys".to_owned(), Value::String(keys.clone()));
        // One write: a refusal leaves the old keys bound and the new ones free.
        shortcuts::rebind(
            store,
            &table,
            listed.keys(),
            listed.origin == Origin::Default,
        )
        .map_err(|error| error.to_string())?;
        Ok(Some(keys))
    }

    /// Takes `listed`'s keys from its action: the user's binding goes, a default is disabled.
    fn free(&self, store: &Store, listed: &Listed) -> Result<(), String> {
        match listed.origin {
            Origin::User => shortcuts::unbind(store, listed.keys()),
            Origin::Default => {
                let mut off = Table::new();
                off.insert("keys".to_owned(), Value::String(listed.keys().to_owned()));
                off.insert("action".to_owned(), Value::String("disable".to_owned()));
                shortcuts::bind(store, &off)
            }
        }
        .map_err(|error| error.to_string())
    }

    /// Removes the binding at `at`, unless another document owns it.
    pub fn remove(&mut self, ctx: &Ctx, at: usize) {
        let Some(listed) = self.listing.get(at) else {
            return;
        };
        let result = check_remove(&self.bindings, &identity(listed))
            .map_err(|refusal| match refusal {
                Refusal::Protected(holder) | Refusal::Taken(holder) => {
                    tr("{} can be reassigned, not removed").replacen("{}", &holder, 1)
                }
            })
            .and_then(|()| {
                let store = self.store.as_ref().map_err(ToString::to_string)?;
                self.free(store, listed)
            });
        match result {
            Ok(()) => {
                self.bound.saved();
            }
            Err(error) => {
                tracing::warn!(%error, "a shortcut is not removed");
                self.bound.refuse(Control::RemoveShortcut(at), error);
            }
        }
        ctx.dirty.notify();
    }
}

/// Gives localed `keymap`, the layouts, variants and options joined as it takes them, with the
/// model it holds: `SetX11Keyboard` replaces the whole keymap, and an empty model would clear it
/// (systemd's `x11_context_empty_to_null`, then `x11_context_copy`), so `X11Model` is read first.
/// A model that cannot be read sends nothing, and is shown as the refusal.
fn set_x11_keyboard(
    bus: &gio::DBusConnection,
    keymap: Keymap,
    sent: Rc<RefCell<Sent>>,
    dirty: Notifier,
) {
    // A peer-to-peer connection, a test's, has no names to call.
    let name = bus.unique_name().map(|_| LOCALED);
    let set = bus.clone();
    bus.call(
        name,
        LOCALED_PATH,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(&(LOCALED, "X11Model").to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        move |reply| {
            let model = reply.and_then(|reply| {
                reply
                    .get::<(glib::Variant,)>()
                    .and_then(|(model,)| model.str().map(str::to_owned))
                    .ok_or_else(|| {
                        glib::Error::new(gio::IOErrorEnum::InvalidData, "X11Model is not a string")
                    })
            });
            match model {
                Err(error) => answered(&sent, &dirty, keymap, Err(error)),
                Ok(model) => {
                    let (layout, variant, options) = keymap.clone();
                    set.call(
                        name,
                        LOCALED_PATH,
                        LOCALED,
                        "SetX11Keyboard",
                        Some(&(layout, model, variant, options, true, true).to_variant()),
                        None,
                        // polkit asks for the administrator's password: the call allows it, and
                        // waits as long as a person needs to answer.
                        gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
                        INTERACTIVE_TIMEOUT_MS,
                        gio::Cancellable::NONE,
                        move |reply| answered(&sent, &dirty, keymap, reply.map(|_| ())),
                    );
                }
            }
        },
    );
}

/// Records localed's answer to `keymap` and asks for a draw.
fn answered(
    sent: &RefCell<Sent>,
    dirty: &Notifier,
    keymap: Keymap,
    reply: Result<(), glib::Error>,
) {
    *sent.borrow_mut() = match reply {
        Ok(()) => Sent::Done(keymap),
        Err(mut error) => {
            tracing::error!(%error, "localed refused the system keyboard");
            // The reason alone, without GDBus's "GDBus.Error:<name>: " in front of it.
            gio::DBusError::strip_remote_error(&mut error);
            Sent::Refused(keymap, error.message().to_owned(), false)
        }
    };
    dirty.notify();
}

impl Page for Keyboard {
    fn refusal(&mut self) -> Option<String> {
        self.bound.refusal().or_else(|| {
            let mut sent = self.sent.borrow_mut();
            let Sent::Refused(keymap, error, said @ false) = &mut *sent else {
                return None;
            };
            if keyboard::read().is_ok_and(|xkb| keymap_of(&xkb) == *keymap) {
                *said = true;
                return Some(not_saved(error));
            }
            // The row no longer shows it, so it is never spoken.
            *sent = Sent::Idle;
            None
        })
    }

    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Keyboard"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let view = ui.scroll(column, ctx.look.view_height());
        let body = row::column(ui, view);
        match keyboard::read() {
            Ok(xkb) => {
                self.layouts(ctx, ui, body, &xkb);
                self.typing(ctx, ui, body, &xkb);
                if !xkb.layouts.is_empty() {
                    self.system(ctx, ui, body, &xkb);
                }
            }
            Err(error) => {
                tracing::error!(%error, "the keyboard settings are not shown");
                let text = tr("The keyboard settings cannot be read: {}").replacen(
                    "{}",
                    &error.to_string(),
                    1,
                );
                Self::note_line(ctx, ui, body, text);
            }
        }
        self.shortcuts(ctx, ui, body);
        // A layout gives a page drawn anew its focus back. The row under it is then shown whole:
        // the refusal of its write is the note under its title.
        ui.layout();
        let mut row = ui.focus();
        while let Some(at) = row.filter(|&at| !matches!(ui.widget(at).kind, Kind::Row)) {
            row = ui.widget(at).parent;
        }
        if let Some(row) = row {
            ui.reveal(row);
        }
    }

    fn leave(&mut self) {
        self.bound.left();
        let mut sent = self.sent.borrow_mut();
        if matches!(*sent, Sent::Refused(_, _, true)) {
            *sent = Sent::Idle;
        }
    }

    fn keeps_refusal(&self) -> bool {
        true
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        let (Event::Toggled(id) | Event::Changed(id) | Event::Clicked(id) | Event::Recorded(id)) =
            *event
        else {
            return;
        };
        let Some(control) = self.bound.find(id) else {
            return;
        };
        match control {
            Control::Layout(at) => {
                let Some(choice) = ui.chosen(id).and_then(|at| self.choices.get(at)).cloned()
                else {
                    return;
                };
                self.update(ctx, control, false, |xkb| {
                    if let Some(layout) = xkb.layouts.get_mut(at) {
                        *layout = choice.stored();
                    }
                });
            }
            Control::AddLayout => {
                let chosen = ui.chosen(id).and_then(|at| at.checked_sub(1));
                let Some(choice) = chosen.and_then(|at| self.choices.get(at)).cloned() else {
                    return;
                };
                self.update(ctx, control, true, |xkb| xkb.layouts.push(choice.stored()));
            }
            Control::RemoveLayout(at) => self.update(ctx, control, true, |xkb| {
                if at < xkb.layouts.len() {
                    xkb.layouts.remove(at);
                }
            }),
            Control::Compose => {
                let Some(key) = ui.chosen(id).and_then(|at| self.compose.get(at)).cloned() else {
                    return;
                };
                self.update(ctx, control, false, |xkb| {
                    xkb.set_compose(Some(key.as_str()).filter(|key| !key.is_empty()));
                });
            }
            Control::Delay => {
                let Some(value) = ui.value(id) else { return };
                let delay = whole(value, &REPEAT_DELAY);
                self.update(ctx, control, false, |xkb| xkb.repeat_delay = delay);
            }
            Control::Rate => {
                let Some(value) = ui.value(id) else { return };
                let rate = whole(value, &REPEAT_RATE);
                self.update(ctx, control, false, |xkb| xkb.repeat_rate = rate);
            }
            Control::System => self.call_localed(ctx),
            Control::Capture(at) => {
                if let Some(shortcut) = ui.shortcut(id).cloned() {
                    self.assign(ctx, at, &shortcut);
                }
            }
            Control::RemoveShortcut(at) => self.remove(ctx, at),
        }
    }
}

/// A slider's value as a whole number held to `range`.
fn whole(value: f64, range: &std::ops::RangeInclusive<u32>) -> u32 {
    let (min, max) = (f64::from(*range.start()), f64::from(*range.end()));
    if value.is_nan() {
        return *range.start();
    }
    // In range after the clamp, so the cast neither wraps nor saturates.
    value.round().clamp(min, max) as u32
}

/// The canonical keys of a recorded combination, `None` for modifiers alone.
pub fn keys_of(shortcut: &Shortcut) -> Option<String> {
    let key = shortcut.key.as_deref()?;
    let held = shortcut.modifiers;
    let mut parts: Vec<&str> = Vec::new();
    for (on, name) in [
        (held.logo, "Super"),
        (held.ctrl, "Ctrl"),
        (held.alt, "Alt"),
        (held.shift, "Shift"),
    ] {
        if on {
            parts.push(name);
        }
    }
    parts.push(key);
    Some(parts.join("+"))
}

/// The combination of canonical `keys`, as the capture holds it.
fn shortcut_of(keys: &str) -> Shortcut {
    let mut modifiers = KeyModifiers::default();
    let mut key = None;
    for part in keys.split('+') {
        match part {
            "Super" => modifiers.logo = true,
            "Ctrl" => modifiers.ctrl = true,
            "Alt" => modifiers.alt = true,
            "Shift" => modifiers.shift = true,
            other => key = Some(other.to_owned()),
        }
    }
    Shortcut { modifiers, key }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pages::test_harness::Harness;

    /// The page on a preference store of its own, with no localed.
    pub(crate) fn page_on(name: &str) -> Keyboard {
        let dir = std::env::temp_dir().join(format!("athanor-{name}-{}", std::process::id()));
        let mut page = Keyboard::new(None);
        page.store = Ok(Store::at(dir));
        page
    }

    /// The page with the layouts of a user who chose `evdev.xml`'s longest, alone and beside
    /// another: the store the page reads them from is the session's, not a test's.
    pub(crate) struct LongLayouts(pub Keyboard);

    impl Page for LongLayouts {
        fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
            let long = "Portuguese (Brazil, IBM/Lenovo ThinkPad, no dead keys)";
            self.0.offered = Some(vec![AvailableLayout {
                name: "br".into(),
                description: long.into(),
                variants: Vec::new(),
            }]);
            self.0.draw(ctx, ui, column);
            let view = ui.widget(column).children[1];
            let body = ui.widget(view).children[0];
            let layout = Layout {
                layout: "br".into(),
                variant: String::new(),
            };
            for count in [1, 2] {
                let xkb = XkbLayouts {
                    layouts: vec![layout.clone(); count],
                    ..XkbLayouts::default()
                };
                self.0.layouts(ctx, ui, body, &xkb);
            }
        }

        fn refusal(&mut self) -> Option<String> {
            self.0.refusal()
        }

        fn leave(&mut self) {
            self.0.leave();
        }
    }

    #[test]
    fn a_slider_value_is_held_to_its_range() {
        assert_eq!(whole(-5.0, &REPEAT_DELAY), 100);
        assert_eq!(whole(5000.0, &REPEAT_DELAY), 3000);
        assert_eq!(whole(25.4, &REPEAT_RATE), 25);
        assert_eq!(whole(f64::NAN, &REPEAT_RATE), 1);
    }

    #[test]
    fn leaving_keeps_a_refusal_not_yet_spoken() {
        let mut page = Keyboard::new(None);
        let keymap = || (String::new(), String::new(), String::new());
        *page.sent.borrow_mut() = Sent::Refused(keymap(), "denied".to_owned(), false);
        page.leave();
        assert!(matches!(*page.sent.borrow(), Sent::Refused(..)));

        page.bound
            .refuse(Control::RemoveShortcut(0), "locked".to_owned());
        page.leave();
        assert_eq!(page.refusal(), Some(not_saved("locked")));
        page.leave();
        assert_eq!(page.bound.error(Control::RemoveShortcut(0)), None);
        assert!(page.keeps_refusal(), "the window leaves it to the page");
    }

    #[test]
    fn a_combination_and_its_keys_round_trip() {
        for keys in ["Super+space", "Super+Ctrl+Alt+Shift+Tab", "F5", "Ctrl+a"] {
            let shortcut = shortcut_of(keys);
            assert_eq!(keys_of(&shortcut).as_deref(), Some(keys));
        }
        let alone = Shortcut {
            modifiers: KeyModifiers::default(),
            key: None,
        };
        assert_eq!(keys_of(&alone), None);
    }

    // "Close the window" has two rows, Super+q and Alt+F4: the second one is rebound, so a
    // focus that follows the row's place among them lands on the first.
    #[test]
    fn a_reassigned_binding_keeps_the_focus() {
        let dir =
            std::env::temp_dir().join(format!("athanor-settings-keys-{}", std::process::id()));
        let _stale = std::fs::remove_dir_all(&dir);
        let mut page = Keyboard::new(None);
        page.store = Ok(Store::at(dir.clone()));
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let row = |page: &Keyboard, keys: &str| {
            page.listing
                .iter()
                .position(|listed| Combo::from_keys(listed.keys()) == Combo::from_keys(keys))
                .expect("the row")
        };
        let mut keys = "Alt+F4".to_owned();
        for (capture, key) in [(true, "j"), (false, "k")] {
            let at = row(&page, &keys);
            let control = |at| match capture {
                true => Control::Capture(at),
                false => Control::RemoveShortcut(at),
            };
            let focused = page.bound.widget(control(at)).expect("the row's control");
            harness.ui.set_focus(Some(focused));
            let mut modifiers = KeyModifiers::default();
            (modifiers.logo, modifiers.ctrl, modifiers.alt) = (true, true, true);
            let shortcut = Shortcut {
                modifiers,
                key: Some(key.into()),
            };
            page.assign(&harness.ctx(), at, &shortcut);
            assert_eq!(page.refusal(), None, "{key} is free");
            harness.draw(&mut page);
            keys = format!("Super+Ctrl+Alt+{key}");
            let now = page.bound.widget(control(row(&page, &keys)));
            assert_eq!(harness.ui.focus(), now, "capture: {capture}");
        }
        let _removed = std::fs::remove_dir_all(&dir);
    }

    // Three bindings close the window: Super+q is removed, and its keys, free again, are given
    // to Alt+F4.
    #[test]
    fn a_binding_given_a_removed_ones_keys_keeps_the_focus() {
        for capture in [true, false] {
            let dir = std::env::temp_dir().join(format!(
                "athanor-settings-keys-back-{}-{capture}",
                std::process::id()
            ));
            let _stale = std::fs::remove_dir_all(&dir);
            let mut page = Keyboard::new(None);
            page.store = Ok(Store::at(dir.clone()));
            let mut harness = Harness::new();
            harness.draw(&mut page);
            let row = |page: &Keyboard, keys: &str| {
                page.listing
                    .iter()
                    .position(|listed| Combo::from_keys(listed.keys()) == Combo::from_keys(keys))
                    .expect("the row")
            };
            let control = |at| match capture {
                true => Control::Capture(at),
                false => Control::RemoveShortcut(at),
            };
            let mut third = page.listing[row(&page, "Alt+F4")].binding.clone();
            third.insert("keys".to_owned(), Value::String("Super+Ctrl+m".to_owned()));
            shortcuts::bind(page.store.as_ref().expect("the store"), &third).expect("bound");
            harness.draw(&mut page);
            let at = row(&page, "Super+q");
            page.remove(&harness.ctx(), at);
            assert_eq!(page.refusal(), None, "Super+q is removed");
            harness.draw(&mut page);
            let at = row(&page, "Alt+F4");
            let focused = page.bound.widget(control(at)).expect("the row's control");
            harness.ui.set_focus(Some(focused));
            page.assign(&harness.ctx(), at, &shortcut_of("Super+q"));
            assert_eq!(page.refusal(), None, "Super+q is free");
            harness.draw(&mut page);
            let now = page.bound.widget(control(row(&page, "Super+q")));
            assert_eq!(harness.ui.focus(), now, "capture: {capture}");
            let _removed = std::fs::remove_dir_all(&dir);
        }
    }
}
