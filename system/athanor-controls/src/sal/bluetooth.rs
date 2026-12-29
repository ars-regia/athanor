//! The Bluetooth page drawn with athanor-sal (doc_bar.md, BR3): the adapter's power, the paired
//! devices to connect and disconnect, and, on the bar's page, the devices nearby while the page
//! is on screen. A press on a nearby device asks athanor-sessiond, which owns the session's one
//! agent, to pair it (`os.athanor.Agents1.PairDevice`, doc_session_daemons.md SD24), and the
//! bar's page draws the prompts athanor-sessiond asks of the bar (`os.athanor.PairingPrompt1`).
//! The control center's page, [`Page::new`], pairs nothing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use athanor_sal::{Align, Event, Image, Kind, Rgba, TextStyle, Ui, WidgetId, Wrap};
use athanor_services::agents::{self, Reason, Request};
use athanor_services::bluetooth::{self, BluetoothCommand, BluetoothState, Device};
use tokio::sync::{mpsc, oneshot};

use super::widgets::{column, heading, icon_image, icon_images, switch_row, Failure, Look};
use super::Turn;
use crate::bridge;
use crate::i18n::{tr, tr_with};
use crate::Services;

thread_local! {
    static SERVICE: RefCell<Option<Rc<Service>>> = const { RefCell::new(None) };
}

/// What athanor-sessiond asks the person to see, until it is answered or withdrawn.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Prompt {
    /// This process' own number of the prompt, never given twice: athanor-sessiond counts its
    /// ids from one again when it restarts.
    serial: u64,
    /// athanor-sessiond's id of the prompt, which its withdrawal names.
    id: u32,
    label: String,
    /// The six digits both devices show, the code to type on the other device, or nothing
    /// for the question whether to pair.
    code: String,
    /// A yes to give, answered through [`Service::pending`]: the question whether to pair or
    /// the digits to compare. Otherwise a code to type on the other device, which only Cancel
    /// answers.
    confirm: bool,
}

/// The Bluetooth model of the process, which every page shows, and the agent's requests.
struct Service {
    commands: mpsc::UnboundedSender<BluetoothCommand>,
    /// The model's last state, which `bridge::follow` keeps current; `None` while BlueZ is
    /// away.
    state: RefCell<Option<BluetoothState>>,
    /// Counts the changes a page shows: a state, a request, a request answered or withdrawn.
    states: Cell<u64>,
    /// Counts the actions that did not complete: the model refused them or had ended.
    failures: Cell<u64>,
    /// The prompt of athanor-sessiond a pairing page shows.
    prompt: RefCell<Option<Prompt>>,
    /// The last [`Prompt::serial`] given.
    serial: Cell<u64>,
    /// The answer `prompt` waits for, until the person gives it; dropped, it is a no.
    pending: RefCell<Option<oneshot::Sender<bool>>>,
    /// Whether this process serves athanor-sessiond's prompts: the first pairing page starts it.
    prompts: Cell<bool>,
    /// Whether [`Page::wants_open`] has said so for `prompt`.
    announced: Cell<bool>,
    /// The pages that pair: a request with none is declined.
    pairing: Cell<u32>,
    /// The pages that pair on screen: discovery runs while at least one is.
    open: Cell<u32>,
}

impl Service {
    fn get(services: &Services) -> Rc<Service> {
        if let Some(service) = SERVICE.with(|cell| cell.borrow().clone()) {
            return service;
        }
        let (states, commands) = services.bluetooth.clone();
        let service = Rc::new(Service::new(commands));
        SERVICE.with(|cell| cell.replace(Some(service.clone())));
        // Weak: the thread-local owns the service.
        let weak = Rc::downgrade(&service);
        bridge::follow(states, move |state: &Option<BluetoothState>| {
            if let Some(service) = weak.upgrade() {
                service.follow(state);
            }
        });
        service
    }

    /// Serves athanor-sessiond's prompts in this process, once: a pairing page draws them.
    fn serve_prompts(self: &Rc<Service>) {
        if self.prompts.replace(true) {
            return;
        }
        let Some(requests) = bridge::pairing_prompts() else {
            tracing::warn!("no runtime for the models; the pairing prompts are not served");
            return;
        };
        let weak = Rc::downgrade(self);
        bridge::drain(requests, move |request| {
            if let Some(service) = weak.upgrade() {
                service.request(request);
            }
        });
    }

    fn new(commands: mpsc::UnboundedSender<BluetoothCommand>) -> Service {
        Service {
            commands,
            state: RefCell::new(None),
            states: Cell::new(0),
            failures: Cell::new(0),
            prompt: RefCell::new(None),
            serial: Cell::new(0),
            pending: RefCell::new(None),
            prompts: Cell::new(false),
            announced: Cell::new(false),
            pairing: Cell::new(0),
            open: Cell::new(0),
        }
    }

    /// A state of the model; a refusal it counted is a failure the page shows. This
    /// process's model pairs nothing, so no refusal is a pairing the person declined.
    fn follow(&self, state: &Option<BluetoothState>) {
        let refused = |s: &Option<BluetoothState>| s.as_ref().map(|s| s.refused);
        if let (Some(now), Some(before)) = (refused(state), refused(&self.state.borrow())) {
            if now != before {
                self.failed();
            }
        }
        self.state.replace(state.clone());
        self.changed();
    }

    fn changed(&self) {
        self.states.set(self.states.get() + 1);
    }

    fn failed(&self) {
        self.failures.set(self.failures.get() + 1);
    }

    fn send(&self, command: BluetoothCommand) {
        if let Err(err) = self.commands.send(command) {
            tracing::warn!(error = %err, "the Bluetooth model did not take a command");
            // The channel is unbounded, so a send fails only when the model has ended: the
            // action did not complete, as for a refusal, and the page shows the state again.
            self.failed();
            self.changed();
        }
    }

    /// A device's row was pressed: a connected one disconnects, a paired one connects, a
    /// nearby one is athanor-sessiond's to pair, which the press asks for: the press is the
    /// person's yes (SD24). A request athanor-sessiond refused is a failure the page shows.
    fn pressed(self: &Rc<Service>, device: &Device) {
        let path = device.path.clone();
        if device.connected {
            self.send(BluetoothCommand::Disconnect(path));
        } else if device.paired {
            self.send(BluetoothCommand::Connect(path));
        } else {
            let Some(taken) = bridge::pair_device(path) else {
                self.failed();
                self.changed();
                return;
            };
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                let refused = match taken.await {
                    Ok(Ok(())) => return,
                    Ok(Err(err)) => err,
                    Err(_) => "the models' runtime ended".to_owned(),
                };
                tracing::warn!(error = %refused, "athanor-sessiond did not take the pairing");
                if let Some(service) = weak.upgrade() {
                    service.failed();
                    service.changed();
                }
            });
        }
    }

    /// What athanor-sessiond asks the person to see: kept for a pairing page to show. A
    /// prompt with no pairing page, or while another waits, is answered no. A pairing that
    /// failed after the person's yes is a failure the page shows.
    fn request(&self, request: Request) {
        let (asked, reply) = match request {
            Request::Ask(asked, reply) => (asked, reply),
            Request::Withdraw(id, reason) => {
                if self.prompt.borrow().as_ref().is_some_and(|p| p.id == id) {
                    // A dropped answer is a no, which athanor-sessiond no longer waits for.
                    self.pending.take();
                    self.prompt.take();
                    self.changed();
                }
                if reason == Reason::Failed {
                    self.failed();
                    self.changed();
                }
                return;
            }
        };
        if self.pairing.get() == 0 || self.pending.borrow().is_some() {
            // athanor-sessiond has already stopped waiting when a send fails: nothing to
            // tell it.
            reply.send(false).ok();
            return;
        }
        self.pending.replace(Some(reply));
        self.serial.set(self.serial.get().wrapping_add(1));
        self.prompt.replace(Some(Prompt {
            serial: self.serial.get(),
            id: asked.id,
            label: asked.device,
            code: asked.code,
            confirm: asked.kind != agents::Kind::DisplayCode,
        }));
        self.announced.set(false);
        self.changed();
    }

    /// The person's answer to the prompt: a yes or a no, and Cancel on a code to type is a no.
    fn answer(&self, confirmed: bool) {
        self.prompt.take();
        if let Some(sender) = self.pending.take() {
            // athanor-sessiond has already stopped waiting when a send fails: nothing to
            // tell it.
            sender.send(confirmed).ok();
        }
        self.changed();
    }

    /// A pairing page came on screen or left it: discovery runs while one is.
    fn discovery(&self, shown: bool) {
        let before = self.open.get();
        let after = if shown {
            before + 1
        } else {
            before.saturating_sub(1)
        };
        self.open.set(after);
        if (before == 0) != (after == 0) {
            // A discovery that did not start is no action of the person's: nothing to report.
            if let Err(err) = self.commands.send(BluetoothCommand::Discovery(after > 0)) {
                tracing::warn!(error = %err, "the Bluetooth model did not take a command");
            }
        }
    }
}

/// A device's row name: its label, and that it is connected.
fn device_name(device: &Device) -> String {
    if device.connected {
        tr_with("{device}, connected", "device", &device.label)
    } else {
        device.label.clone()
    }
}

/// The question on screen, whose widgets are its own: none is ever used for another one, so
/// that a press, a held key or the keyboard's place on one cannot reach the next.
struct Asked {
    /// The [`Prompt::serial`] it shows.
    serial: u64,
    cancel: WidgetId,
    /// Pair, where there is a yes to give.
    confirm: Option<WidgetId>,
}

impl Asked {
    /// Adds the question `prompt` asks under `parent`, a secondary line drawn as `caption`,
    /// with the keyboard on Cancel: no key pressed as it appears says yes.
    fn new(ui: &mut Ui, parent: WidgetId, caption: &(TextStyle, Rgba), prompt: &Prompt) -> Asked {
        let device = &prompt.label;
        let (title, note) = if prompt.confirm && prompt.code.is_empty() {
            // Settings' request: the question whether to pair, before any digits.
            (
                tr_with("Pair with {device}?", "device", device),
                String::new(),
            )
        } else if prompt.confirm {
            (
                tr_with("Pair with {device}?", "device", device),
                tr_with(
                    "Pair only if {device} shows the same number.",
                    "device",
                    device,
                ),
            )
        } else {
            (
                tr_with("Pairing with {device}", "device", device),
                tr_with(
                    "Type this code on {device}, then press Enter there.",
                    "device",
                    device,
                ),
            )
        };
        let question = column(ui, parent);
        ui.set_key(question, ("question", prompt.serial));
        let mut read = Vec::new();
        for (text, secondary) in [(&title, false), (&prompt.code, false), (&note, true)] {
            if text.is_empty() {
                continue;
            }
            let label = ui.add(question, Kind::Label(text.clone()));
            ui.set_wrap(label, Some(Wrap::default()));
            if secondary {
                ui.set_text_style(label, caption.0.clone());
                ui.set_ink(label, Some(caption.1));
            } else {
                // The digits too: large enough to compare across the room.
                ui.set_text_style(label, heading());
            }
            read.push(text.as_str());
        }
        // A screen reader on a button reads what it answers: the device, the digits and the
        // instruction to compare them.
        let description = read.join(" ");
        let buttons = ui.add(question, Kind::Row);
        ui.set_align(buttons, [Align::End, Align::Fill]);
        let mut button = |key, name: String| {
            let button = ui.add(buttons, Kind::Button(name));
            ui.set_key(button, key);
            ui.set_description(button, Some(&description));
            button
        };
        let cancel = button("cancel", tr("Cancel"));
        let confirm = prompt.confirm.then(|| button("pair", tr("Pair")));
        ui.set_focus(Some(cancel));
        Asked {
            serial: prompt.serial,
            cancel,
            confirm,
        }
    }

    /// The answer a click on `id` gives, if it is one of the question's buttons.
    fn answer(&self, id: WidgetId) -> Option<bool> {
        if self.confirm == Some(id) {
            Some(true)
        } else {
            (id == self.cancel).then_some(false)
        }
    }
}

/// The widgets of the page in the surface's [`Ui`].
struct Ids {
    list: WidgetId,
    power: WidgetId,
    paired: WidgetId,
    nearby_title: WidgetId,
    nearby: WidgetId,
    /// Each device's row, in the order of [`Page::devices`].
    rows: Vec<(WidgetId, Device)>,
    /// How many of `rows` are paired.
    paired_rows: usize,
    /// Every device icon, from the [`Look`] of the build: `turn`, which has none, sets a row's
    /// new icon in place.
    icons: Vec<(&'static str, Option<Image>)>,
    /// What holds the question's widgets, hidden while there is none.
    prompt: WidgetId,
    /// The question on screen.
    asked: Option<Asked>,
    /// A secondary line's style and ink, from the [`Look`] of the build: `turn`, which has
    /// none, adds a question's own lines.
    caption: (TextStyle, Rgba),
    failure: Failure,
}

/// The Bluetooth page: one per surface, over the one model of the process. The surface adds it
/// to its widgets with [`Page::build`], calls [`Page::turn`] in each turn of its loop and hands
/// it every event with [`Page::event`]. A pairing page asks [`Page::wants_open`] while it is
/// hidden, so that the agent's request opens it, and [`Page::wants_close`] after each event,
/// to close the surface once the person confirmed a pairing.
pub struct Page {
    service: Rc<Service>,
    pairing: bool,
    /// The state the page shows, and the last failure it said, or let go while off screen. One
    /// that comes with a rebuild waits for the page built again: the surface drops the old
    /// page's [`Ui`] unannounced.
    seen: (u64, u64),
    /// A failure's note is on screen: a page built again, while the old one is, shows it too.
    noted: bool,
    ids: Option<Ids>,
    /// Whether the page is on screen: built, and not closed since.
    shown: bool,
    close: bool,
}

impl Page {
    /// The page of a surface that does not pair: the paired devices to connect, disconnect and
    /// switch, no nearby list and no discovery.
    pub fn new(services: &Services) -> Page {
        Page::with(Service::get(services), false)
    }

    /// The page of the surface that pairs, the bar's: the devices nearby while it is on screen,
    /// and the prompts athanor-sessiond asks of this process, which it starts serving.
    pub fn with_pairing(services: &Services) -> Page {
        let service = Service::get(services);
        service.serve_prompts();
        Page::with(service, true)
    }

    fn with(service: Rc<Service>, pairing: bool) -> Page {
        if pairing {
            service.pairing.set(service.pairing.get() + 1);
        }
        Page {
            service,
            pairing,
            seen: (0, 0),
            noted: false,
            ids: None,
            shown: false,
            close: false,
        }
    }

    /// Whether the model changed since the page last showed it: the surface calls
    /// [`Page::turn`] then.
    pub fn changed(&self) -> bool {
        (self.service.states.get(), self.service.failures.get()) != self.seen
    }

    /// Whether the surface should open the page: the agent asked the person while the page
    /// was hidden. True once for each request; the page built next shows it.
    pub fn wants_open(&mut self) -> bool {
        let service = &self.service;
        let wants = self.pairing
            && !self.shown
            && service.prompt.borrow().is_some()
            && !service.announced.get();
        if wants {
            service.announced.set(true);
        }
        wants
    }

    /// Whether the surface should close, as the GTK page's host: the person confirmed a
    /// pairing. True once.
    pub fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }

    /// Adds the page's widgets as a column under `parent`, showing the model's state, and
    /// returns the column, its rows with `look`'s icons. A page built again, in a new [`Ui`],
    /// leaves the old one's widgets; a request it was showing stays.
    pub fn build(&mut self, ui: &mut Ui, parent: WidgetId, look: &mut Look) -> WidgetId {
        let page = column(ui, parent);
        let list = column(ui, page);
        let power = switch_row(ui, list, &tr("Bluetooth"), false);
        ui.set_text_style(power, heading());
        let paired = column(ui, list);
        let nearby_title = ui.add(list, Kind::Label(tr("Nearby devices")));
        look.note(ui, nearby_title);
        let nearby = column(ui, list);
        let (devices, paired_rows) = self.devices();
        let icons = icon_images(look, bluetooth::ICONS);
        let rows = devices
            .into_iter()
            .enumerate()
            .map(|(place, device)| {
                let list = if place < paired_rows { paired } else { nearby };
                // The kind's icon, then the name, as the GTK row's box.
                let name = device_name(&device);
                let icon = icon_image(&icons, device.icon);
                let row = ui.labelled_button(list, &name, icon, look.icon_size, &name);
                ui.set_key(row, &device.path);
                (row, device)
            })
            .collect();

        let prompt = column(ui, page);
        ui.set_visible(prompt, false);

        let failure = Failure::new(ui, page, look);
        if self.shown && self.service.failures.get() != self.seen.1 {
            self.noted |= failure.show(ui);
        } else if self.noted {
            failure.restore(ui);
        }
        self.ids = Some(Ids {
            list,
            power,
            paired,
            nearby_title,
            nearby,
            rows,
            paired_rows,
            icons,
            prompt,
            asked: None,
            caption: (look.caption.clone(), look.secondary),
            failure,
        });
        if !self.shown && self.pairing {
            self.service.discovery(true);
        }
        self.shown = true;
        self.show(ui);
        page
    }

    /// The devices to show, the paired ones and then, on a page that pairs, the nearby ones,
    /// and how many are paired. While the page is on screen a device keeps the place of its
    /// row, whatever the model's order becomes, and one that came since is after the others: no
    /// row moves from under the pointer. The next opening has the model's order.
    fn devices(&self) -> (Vec<Device>, usize) {
        let state = self.service.state.borrow();
        let Some(state) = state.as_ref() else {
            return (Vec::new(), 0);
        };
        let shown = self.ids.as_ref().filter(|_| self.shown);
        let shown = shown.map_or(&[][..], |ids| ids.rows.as_slice());
        let place = |device: &Device| {
            let place = shown.iter().position(|(_, d)| d.path == device.path);
            place.unwrap_or(usize::MAX)
        };
        let mut devices = state.paired.clone();
        devices.sort_by_key(place);
        let paired = devices.len();
        if self.pairing {
            let mut nearby = state.nearby.clone();
            nearby.sort_by_key(place);
            devices.append(&mut nearby);
        }
        (devices, paired)
    }

    /// Shows what changed since the last call: a new state or request, a device's new label,
    /// connection or icon in its row, and a failure as the note under the page. A device that
    /// came or went, or one with the focus as Bluetooth is turned off, asks for the page to be
    /// built again.
    pub fn turn(&mut self, ui: &mut Ui) -> Turn {
        let now = (self.service.states.get(), self.service.failures.get());
        if now == self.seen {
            return Turn::Unchanged;
        }
        let (devices, paired) = self.devices();
        let off = self
            .service
            .state
            .borrow()
            .as_ref()
            .is_some_and(|state| !state.powered);
        let rebuild = self.ids.as_mut().is_some_and(|ids| {
            // Hidden in place, the row with the focus would give it to the switch, which a key
            // meant for the device would turn on again.
            if off && ids.rows.iter().any(|(id, _)| ui.focus() == Some(*id)) {
                return true;
            }
            let rows = ids.rows.iter().map(|(_, d)| &d.path);
            if ids.paired_rows != paired || !rows.eq(devices.iter().map(|d| &d.path)) {
                return true;
            }
            // The same devices: a new icon, label or connection is set in place.
            for ((id, shown), device) in ids.rows.iter_mut().zip(devices) {
                if shown.icon != device.icon {
                    ui.set_image(*id, icon_image(&ids.icons, device.icon));
                }
                if *shown != device {
                    let name = device_name(&device);
                    ui.set_text(*id, &name);
                    ui.set_shown_text(*id, &name);
                    *shown = device;
                }
            }
            false
        });
        if rebuild {
            // The page built again keeps the keyboard's place of this one, so a new question
            // takes it here first.
            self.show_question(ui);
            return Turn::Rebuild;
        }
        let failed = now.1 != self.seen.1;
        self.show(ui);
        if let (true, Some(ids)) = (failed, &self.ids) {
            self.noted |= ids.failure.show(ui);
        }
        Turn::Updated
    }

    /// The page left the screen: a note says nothing of the actions to come, a confirmation it
    /// showed is declined and discovery stops with the last pairing page.
    pub fn closed(&mut self, ui: &mut Ui) {
        self.noted = false;
        if let Some(ids) = &self.ids {
            ids.failure.hide(ui);
        }
        self.left();
        self.show(ui);
    }

    /// The surface dropped the [`Ui`] that held the page, as a popover that closed: the page
    /// leaves the screen as [`Page::closed`] says, with no widgets left to set.
    pub fn dropped(&mut self) {
        self.noted = false;
        self.ids = None;
        self.left();
    }

    /// Takes `event` if it is one of the page's widgets': whether it was.
    pub fn event(&mut self, ui: &mut Ui, event: &Event) -> bool {
        let Some(ids) = &self.ids else {
            return false;
        };
        match *event {
            Event::Toggled(id) if id == ids.power => {
                self.service.send(BluetoothCommand::Power(ui.is_active(id)));
            }
            Event::Clicked(id) => {
                let answer = ids
                    .asked
                    .as_ref()
                    .and_then(|asked| Some((asked.serial, asked.answer(id)?)));
                if let Some((serial, confirmed)) = answer {
                    self.finish(ui, serial, confirmed);
                } else if let Some((_, device)) = ids.rows.iter().find(|(row, _)| *row == id) {
                    self.service.pressed(device);
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }

    /// The person answered the prompt `serial`: back to the list, and the surface closes once
    /// the digits are confirmed. A yes to the question whether to pair keeps it open for the
    /// digits. A prompt that another took the place of, or that is gone, is answered no more.
    fn finish(&mut self, ui: &mut Ui, serial: u64, confirmed: bool) {
        let digits = self
            .service
            .prompt
            .borrow()
            .as_ref()
            .filter(|p| p.serial == serial)
            .map(|p| p.confirm && !p.code.is_empty());
        let Some(digits) = digits else {
            return;
        };
        self.service.answer(confirmed);
        self.close = digits && confirmed;
        // The question alone: what the model said meanwhile is the next turn's to show.
        self.show_question(ui);
    }

    /// The page is off screen: a confirmation it showed is declined, a code it showed is let
    /// go, and discovery stops with the last pairing page.
    fn left(&mut self) {
        if !std::mem::take(&mut self.shown) || !self.pairing {
            return;
        }
        if self.service.prompt.borrow().is_some() {
            self.service.answer(false);
        }
        self.service.discovery(false);
    }

    fn show(&mut self, ui: &mut Ui) {
        self.seen = (self.service.states.get(), self.service.failures.get());
        let Some(ids) = &self.ids else {
            return;
        };
        let state = self.service.state.borrow();
        // Nothing is nearby before the first state, and never on a page that does not pair.
        let finding = self.pairing
            && state
                .as_ref()
                .is_some_and(|state| state.powered && state.discovering);
        ui.set_visible(ids.nearby_title, finding);
        ui.set_visible(ids.nearby, finding);
        if let Some(state) = state.as_ref() {
            ui.set_active(ids.power, state.powered);
            ui.set_visible(ids.paired, state.powered);
        }
        drop(state);
        self.show_question(ui);
    }

    /// Shows the question that waits in the place of the list, in widgets of its own, or the
    /// list when there is none; the one already on screen stays as it is.
    fn show_question(&mut self, ui: &mut Ui) {
        let Some(ids) = &mut self.ids else {
            return;
        };
        let prompt = self.service.prompt.borrow();
        let prompt = prompt.as_ref().filter(|_| self.pairing);
        if ids.asked.as_ref().map(|asked| asked.serial) == prompt.map(|prompt| prompt.serial) {
            return;
        }
        ui.remove_children(ids.prompt);
        ui.set_visible(ids.list, prompt.is_none());
        ui.set_visible(ids.prompt, prompt.is_some());
        ids.asked = prompt.map(|prompt| Asked::new(ui, ids.prompt, &ids.caption, prompt));
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        // A surface that leaves with its page on screen may never close it: count it closed,
        // or discovery would run on with nothing to show it.
        self.left();
        if self.pairing {
            let pairing = &self.service.pairing;
            pairing.set(pairing.get().saturating_sub(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use athanor_sal::{Key, PointerButton, Theme};

    use super::*;
    use crate::sal::{middle, road};

    fn device(label: &str, connected: bool) -> Device {
        Device {
            path: format!("/org/bluez/hci0/dev_{label}"),
            label: label.to_owned(),
            icon: "audio-headphones-symbolic",
            connected,
            paired: true,
        }
    }

    fn nearby(label: &str) -> Device {
        Device {
            paired: false,
            ..device(label, false)
        }
    }

    fn state(paired: Vec<Device>) -> BluetoothState {
        BluetoothState {
            adapter: "/org/bluez/hci0".to_owned(),
            powered: true,
            discovering: false,
            pairable: false,
            discoverable: false,
            paired,
            nearby: Vec::new(),
            refused: 0,
        }
    }

    fn service(state: BluetoothState) -> (Rc<Service>, mpsc::UnboundedReceiver<BluetoothCommand>) {
        let (commands, received) = mpsc::unbounded_channel();
        let service = Rc::new(Service::new(commands));
        service.state.replace(Some(state));
        service.changed();
        (service, received)
    }

    fn page(state: BluetoothState) -> (Page, mpsc::UnboundedReceiver<BluetoothCommand>) {
        let (service, received) = service(state);
        (Page::with(service, false), received)
    }

    fn ids(page: &Page) -> &Ids {
        match &page.ids {
            Some(ids) => ids,
            None => unreachable!("built"),
        }
    }

    /// Cancel and Pair of the question on screen.
    fn buttons(page: &Page) -> (WidgetId, Option<WidgetId>) {
        match &ids(page).asked {
            Some(asked) => (asked.cancel, asked.confirm),
            None => unreachable!("a question"),
        }
    }

    /// The lines of the question on screen.
    fn lines(page: &Page, ui: &Ui) -> Vec<String> {
        let question = ui.widget(ids(page).prompt).children[0];
        let children = ui.widget(question).children.iter();
        children
            .filter_map(|&id| match &ui.widget(id).kind {
                Kind::Label(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn ask(
        service: &Service,
        id: u32,
        kind: agents::Kind,
        label: &str,
        code: &str,
    ) -> oneshot::Receiver<bool> {
        let (reply, answer) = oneshot::channel();
        let asked = agents::Prompt {
            id,
            kind,
            device: label.to_owned(),
            code: code.to_owned(),
        };
        service.request(Request::Ask(asked, reply));
        answer
    }

    fn confirm(service: &Service, label: &str) -> oneshot::Receiver<bool> {
        ask(service, 1, agents::Kind::ConfirmPasskey, label, "123456")
    }

    #[test]
    fn the_page_powers_the_adapter_and_connects_or_disconnects_a_device() {
        let state = state(vec![device("Headphones", true), device("Keyboard", false)]);
        let (mut page, mut received) = page(state);
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        let ids = ids(&page);
        let (power, headphones, keyboard) = (ids.power, ids.rows[0].0, ids.rows[1].0);
        assert!(ui.is_active(power));
        assert!(
            matches!(&ui.widget(headphones).kind, Kind::LabelledButton { text, .. } if text == "Headphones, connected")
        );
        let toggled = ui.activate(power);
        assert!(toggled.is_some_and(|event| page.event(&mut ui, &event)));
        assert!(matches!(
            received.try_recv(),
            Ok(BluetoothCommand::Power(false))
        ));
        for (row, connected) in [(headphones, true), (keyboard, false)] {
            let clicked = ui.activate(row);
            assert!(clicked.is_some_and(|event| page.event(&mut ui, &event)));
            match received.try_recv() {
                Ok(BluetoothCommand::Disconnect(_)) => assert!(connected),
                Ok(BluetoothCommand::Connect(_)) => assert!(!connected),
                other => unreachable!("a connection command, not {other:?}"),
            }
        }
    }

    #[test]
    fn a_device_that_comes_or_goes_rebuilds_the_page_and_a_refusal_shows_the_note() {
        let (mut page, _received) = page(state(vec![device("Keyboard", false)]));
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        assert_eq!(page.turn(&mut ui), Turn::Unchanged);
        assert!(!page.changed());
        page.service.failed();
        assert!(page.changed());
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(ui.is_visible(ids(&page).failure.note));
        page.service.state.replace(Some(state(vec![
            device("Keyboard", false),
            device("Mouse", false),
        ])));
        page.service.changed();
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
    }

    /// A key meant for a device as Bluetooth is turned off elsewhere does not turn it on again.
    #[test]
    fn a_device_hidden_with_the_focus_gives_it_to_no_other_control() {
        let (mut page, _received) = page(state(vec![device("Headphones", true)]));
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        ui.set_focus(Some(ids(&page).rows[0].0));
        let mut off = state(vec![device("Headphones", false)]);
        off.powered = false;
        page.service.state.replace(Some(off));
        page.service.changed();
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
        let mut again = Ui::new("t", Theme::default(), false);
        let back = again.add(Ui::ROOT, Kind::Button("Back".to_owned()));
        page.build(&mut again, Ui::ROOT, &mut Look::plain());
        again.set_focus(Some(back));
        again.carry(&ui);
        assert_eq!(again.focus(), None);
        // The person on the switch keeps the focus there, in place, both ways.
        let power = ids(&page).power;
        again.set_focus(Some(power));
        for powered in [true, false] {
            let mut now = state(vec![device("Headphones", false)]);
            now.powered = powered;
            page.service.state.replace(Some(now));
            page.service.changed();
            assert_eq!(page.turn(&mut again), Turn::Updated);
            assert_eq!(again.focus(), Some(power));
        }
    }

    /// A device that connects, takes a new label or shows another icon keeps its row, which
    /// keeps the keyboard focus on the row the person just pressed; a device that comes or goes
    /// builds the rows again (#1248).
    #[test]
    fn a_device_that_connects_keeps_its_row_and_a_new_device_rebuilds_them() {
        let shown = |ui: &Ui, row| match &ui.widget(row).kind {
            Kind::LabelledButton { label, text, .. } => (label.clone(), text.clone()),
            _ => unreachable!("a labelled button"),
        };
        let (mut page, mut received) = page(state(vec![
            device("Headphones", false),
            device("Keyboard", false),
        ]));
        // The mouse's icon alone has an image: a row's image tells which icon it shows.
        let mut look = Look {
            icon: Box::new(|name| {
                (name == "input-mouse-symbolic")
                    .then(|| Image::from_rgba8(1, 1, vec![0; 4]).ok())
                    .flatten()
            }),
            ..Look::plain()
        };
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut look);
        let headphones = ids(&page).rows[0].0;
        let mut renamed = device("Keyboard", false);
        renamed.label = "Desk keyboard".to_owned();
        page.service.state.replace(Some(state(vec![
            device("Headphones", true),
            renamed.clone(),
        ])));
        page.service.changed();
        assert_eq!(
            page.turn(&mut ui),
            Turn::Updated,
            "only the rows' state changed"
        );
        assert_eq!(ids(&page).rows[0].0, headphones);
        let connected = tr_with("{device}, connected", "device", "Headphones");
        assert_eq!(shown(&ui, headphones), (connected.clone(), connected));
        let keyboard = ids(&page).rows[1].0;
        let desk = "Desk keyboard".to_owned();
        assert_eq!(shown(&ui, keyboard), (desk.clone(), desk));
        // The row's press acts on the state the update brought.
        let clicked = ui.activate(headphones);
        assert!(clicked.is_some_and(|event| page.event(&mut ui, &event)));
        assert!(matches!(
            received.try_recv(),
            Ok(BluetoothCommand::Disconnect(path)) if path == "/org/bluez/hci0/dev_Headphones"
        ));

        let image = |ui: &Ui| {
            matches!(
                &ui.widget(keyboard).kind,
                Kind::LabelledButton { image: Some(_), .. }
            )
        };
        assert!(!image(&ui));
        let mouse = Device {
            icon: "input-mouse-symbolic",
            ..renamed
        };
        page.service
            .state
            .replace(Some(state(vec![device("Headphones", true), mouse.clone()])));
        page.service.changed();
        assert_eq!(
            page.turn(&mut ui),
            Turn::Updated,
            "only the row's icon changed"
        );
        assert_eq!(ids(&page).rows[1].0, keyboard);
        assert!(image(&ui), "the mouse's icon, set in place");

        for (now, why) in [
            (
                vec![
                    mouse.clone(),
                    device("Headphones", true),
                    device("Speaker", false),
                ],
                "a device came",
            ),
            (vec![device("Headphones", true)], "a device left"),
        ] {
            page.service.state.replace(Some(state(now)));
            page.service.changed();
            assert_eq!(page.turn(&mut ui), Turn::Rebuild, "{why}");
            ui = Ui::new("t", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        }
    }

    /// A device's row, and `later` the same one with another above it and another text.
    fn device_row(later: bool) -> (Ui, WidgetId) {
        let mut devices = vec![device("Keyboard", later)];
        if later {
            devices.insert(0, device("Headphones", true));
        }
        let (mut page, _received) = page(state(devices));
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        let keyboard = ids(&page).rows.iter().find(|(_, d)| d.label == "Keyboard");
        let row = keyboard.expect("the keyboard's row").0;
        (ui, row)
    }

    /// A row is its device's: the focus, a held Space and a press stay on it when another
    /// device comes above and its own text changes.
    #[test]
    fn a_device_keeps_what_the_person_began_on_its_row() {
        crate::sal::keeps_a_row(device_row);
    }

    /// The same in the bar's popover, which is drawn again as a popover opened anew.
    #[test]
    fn a_popover_keeps_what_the_person_began_on_a_device() {
        road::on_shell(
            "sal::bluetooth::tests::a_popover_keeps_what_the_person_began_on_a_device",
            |shell| road::keeps_a_row(shell, device_row),
        );
    }

    /// The model lists the connected devices first. While the page is on screen its rows stay
    /// where they are all the same, and a new device comes after them; the next opening has
    /// the model's order.
    #[test]
    fn the_rows_stay_in_place_until_the_next_opening() {
        let order = |page: &Page| -> Vec<String> {
            let rows = ids(page).rows.iter();
            rows.map(|(_, device)| device.label.clone()).collect()
        };
        let publish = |page: &Page, paired: Vec<Device>, near: &[&str]| {
            let mut now = state(paired);
            now.discovering = true;
            now.nearby = near.iter().map(|label| nearby(label)).collect();
            page.service.state.replace(Some(now));
            page.service.changed();
        };
        let (service, _received) = service(state(Vec::new()));
        let mut page = Page::with(service, true);
        let two = vec![device("Headphones", false), device("Keyboard", false)];
        publish(&page, two, &["Speaker", "Watch"]);
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        let keyboard = ids(&page).rows[1].0;

        let swapped = vec![device("Keyboard", true), device("Headphones", false)];
        publish(&page, swapped.clone(), &["Speaker", "Watch"]);
        assert_eq!(page.turn(&mut ui), Turn::Updated, "another order");
        let shown = ["Headphones", "Keyboard", "Speaker", "Watch"];
        assert_eq!(order(&page), shown);
        assert!(
            matches!(&ui.widget(keyboard).kind, Kind::LabelledButton { text, .. } if text == "Keyboard, connected")
        );

        // The watch is paired and a new device is nearby: each at the end of its list.
        let mut paired = swapped;
        paired.insert(0, device("Watch", true));
        publish(&page, paired, &["Amplifier", "Speaker"]);
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        assert_eq!(
            order(&page),
            ["Headphones", "Keyboard", "Watch", "Speaker", "Amplifier"]
        );

        page.dropped();
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        assert_eq!(
            order(&page),
            ["Watch", "Keyboard", "Headphones", "Amplifier", "Speaker"]
        );
    }

    #[test]
    fn a_note_shown_stays_in_the_page_built_again_until_its_surface_closes() {
        let note = |page: &Page, ui: &Ui| ui.is_visible(ids(page).failure.note);
        let (mut page, _received) = page(state(vec![device("Keyboard", false)]));
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());

        // A refusal that comes with a device that came: the page built again shows it.
        page.service.failed();
        page.service.state.replace(Some(state(vec![
            device("Keyboard", false),
            device("Mouse", false),
        ])));
        page.service.changed();
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
        let mut again = Ui::new("t", Theme::default(), false);
        page.build(&mut again, Ui::ROOT, &mut Look::plain());
        assert!(
            note(&page, &again),
            "the refusal that came with the rebuild"
        );
        assert_eq!(
            again.announcement().map(|(text, _)| text.to_owned()),
            Some(tr("The action did not complete.")),
            "announced on the Ui the surface keeps"
        );

        // Another device comes while the note is on screen: the page built again keeps it.
        page.service.state.replace(Some(state(vec![
            device("Keyboard", true),
            device("Headphones", false),
        ])));
        page.service.changed();
        assert_eq!(page.turn(&mut again), Turn::Rebuild);
        let mut third = Ui::new("t", Theme::default(), false);
        page.build(&mut third, Ui::ROOT, &mut Look::plain());
        assert!(note(&page, &third));
        assert_eq!(
            third.announcement(),
            None,
            "a note already announced is not again"
        );

        // The popover closed: the next one starts without the note.
        page.dropped();
        let mut next = Ui::new("t", Theme::default(), false);
        page.build(&mut next, Ui::ROOT, &mut Look::plain());
        assert!(!note(&page, &next));

        // A refusal in place, then a rebuild: the page built again keeps the note, silent.
        page.service.failed();
        assert_eq!(page.turn(&mut next), Turn::Updated);
        assert!(note(&page, &next));
        page.service
            .state
            .replace(Some(state(vec![device("Keyboard", false)])));
        page.service.changed();
        assert_eq!(page.turn(&mut next), Turn::Rebuild);
        let mut fourth = Ui::new("t", Theme::default(), false);
        page.build(&mut fourth, Ui::ROOT, &mut Look::plain());
        assert!(note(&page, &fourth));
        assert_eq!(fourth.announcement(), None);

        // A refusal with a rebuild the popover closed before: nothing shown, nothing said.
        page.service.failed();
        page.service.state.replace(Some(state(vec![
            device("Keyboard", false),
            device("Mouse", false),
        ])));
        page.service.changed();
        assert_eq!(page.turn(&mut fourth), Turn::Rebuild);
        page.dropped();
        let mut last = Ui::new("t", Theme::default(), false);
        page.build(&mut last, Ui::ROOT, &mut Look::plain());
        assert!(!note(&page, &last));
        assert_eq!(last.announcement(), None);
    }

    /// The surface builds the page again on its own, as for a new height, before `turn` saw the
    /// refusal.
    #[test]
    fn a_refusal_just_before_the_surface_builds_the_page_again_is_said() {
        let (mut page, _received) = page(state(vec![device("Keyboard", false)]));
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        page.service.failed();
        let mut again = Ui::new("t", Theme::default(), false);
        page.build(&mut again, Ui::ROOT, &mut Look::plain());
        assert!(again.is_visible(ids(&page).failure.note));
        assert_eq!(
            again.announcement().map(|(text, _)| text.to_owned()),
            Some(tr("The action did not complete."))
        );
        assert_eq!(page.turn(&mut again), Turn::Unchanged, "said once");
    }

    #[test]
    fn a_page_closed_with_its_ui_kept_forgets_its_note_and_says_nothing() {
        let note = |page: &Page, ui: &Ui| ui.is_visible(ids(page).failure.note);
        let (mut page, _received) = page(state(vec![device("Keyboard", false)]));
        let fresh = |page: &mut Page| {
            let mut ui = Ui::new("t", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &mut Look::plain());
            ui
        };
        let mut ui = fresh(&mut page);

        // A note shown in place, then the page closes: the page built again has none.
        page.service.failed();
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(note(&page, &ui));
        page.closed(&mut ui);
        let mut next = fresh(&mut page);
        assert!(!note(&page, &next));

        // A refusal with a rebuild, then the page closes before it is built again.
        page.service.failed();
        page.service.state.replace(Some(state(vec![
            device("Keyboard", false),
            device("Mouse", false),
        ])));
        page.service.changed();
        assert_eq!(page.turn(&mut next), Turn::Rebuild);
        page.closed(&mut next);
        let mut later = fresh(&mut page);
        assert!(!note(&page, &later));
        assert_eq!(later.announcement(), None);

        // A refusal with a rebuild while the page is closed, as another surface's action
        // fails: the hidden page says nothing, and shows no note when it is built again.
        page.closed(&mut later);
        page.service.failed();
        page.service
            .state
            .replace(Some(state(vec![device("Keyboard", false)])));
        page.service.changed();
        assert_eq!(page.turn(&mut later), Turn::Rebuild);
        let last = fresh(&mut page);
        assert!(!note(&page, &last));
        assert_eq!(last.announcement(), None);
    }

    #[test]
    fn a_pairing_page_discovers_while_on_screen_and_asks_sessiond_to_pair_a_nearby_device() {
        let mut discovering = state(vec![device("Keyboard", false)]);
        discovering.discovering = true;
        discovering.nearby = vec![nearby("Speaker")];
        let (service, mut received) = service(discovering);
        let mut pairing = Page::with(service.clone(), true);
        let mut ui = Ui::new("t", Theme::default(), false);
        pairing.build(&mut ui, Ui::ROOT, &mut Look::plain());
        assert!(matches!(
            received.try_recv(),
            Ok(BluetoothCommand::Discovery(true))
        ));
        let shown = ids(&pairing);
        assert!(ui.is_visible(shown.nearby_title) && ui.is_visible(shown.nearby));
        let speaker = shown.rows[1].0;
        let clicked = ui.activate(speaker);
        assert!(clicked.is_some_and(|event| pairing.event(&mut ui, &event)));
        // The press is athanor-sessiond's to take: the model of the page pairs nothing, and
        // with no runtime to ask on the request is a failure the page shows.
        assert!(received.try_recv().is_err());
        assert_eq!(pairing.turn(&mut ui), Turn::Updated);
        assert!(ui.is_visible(ids(&pairing).failure.note));

        // Built again while on screen, as a popover built anew: discovery is not asked twice.
        pairing.build(&mut ui, Ui::ROOT, &mut Look::plain());
        assert!(received.try_recv().is_err());
        pairing.dropped();
        assert!(matches!(
            received.try_recv(),
            Ok(BluetoothCommand::Discovery(false))
        ));

        // The control center's page shows no nearby device and starts no discovery.
        let mut plain = Page::with(service, false);
        let mut ui = Ui::new("t", Theme::default(), false);
        plain.build(&mut ui, Ui::ROOT, &mut Look::plain());
        assert_eq!(ids(&plain).rows.len(), 1);
        assert!(!ui.is_visible(ids(&plain).nearby));
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn a_confirmation_opens_the_hidden_page_once_and_pair_accepts_and_closes() {
        let (service, _received) = service(state(Vec::new()));
        let mut page = Page::with(service.clone(), true);
        let mut answer = confirm(&service, "Headphones");
        assert!(page.wants_open());
        assert!(!page.wants_open(), "once for each request");
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        let (list, prompt) = (ids(&page).list, ids(&page).prompt);
        let (cancel, Some(pair)) = buttons(&page) else {
            unreachable!("a yes to give")
        };
        assert!(!ui.is_visible(list) && ui.is_visible(prompt));
        assert_eq!(ui.focus(), Some(cancel), "a key never says yes by itself");
        for button in [cancel, pair] {
            assert_eq!(
                ui.description(button),
                Some("Pair with Headphones? 123456 Pair only if Headphones shows the same number.")
            );
        }
        let clicked = ui.activate(pair);
        assert!(clicked.is_some_and(|event| page.event(&mut ui, &event)));
        assert_eq!(answer.try_recv(), Ok(true));
        assert!(page.wants_close());
        assert!(ui.is_visible(list) && !ui.is_visible(prompt));
    }

    /// What a person has under way when a question takes another's place.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Input {
        /// Enter, pressed once the new question shows.
        Enter,
        /// Enter, pressed on the old question before the page's turn.
        EnterBeforeTheTurn,
        /// Space, pressed before and released after.
        Space,
        /// The pointer's button, pressed before and released after at the same point.
        Pointer,
    }

    const INPUTS: [Input; 4] = [
        Input::Enter,
        Input::EnterBeforeTheTurn,
        Input::Space,
        Input::Pointer,
    ];

    /// Begins `input` on `id`, which has the focus.
    fn begin(ui: &mut Ui, id: WidgetId, input: Input) {
        ui.set_focus(Some(id));
        assert_eq!(ui.focus(), Some(id));
        match input {
            Input::Space => assert_eq!(ui.key(Key::Text(" ".into())), None),
            Input::Pointer => {
                let (x, y) = middle(ui, id);
                ui.pointer_press(x, y, PointerButton::Primary);
            }
            Input::Enter | Input::EnterBeforeTheTurn => {}
        }
    }

    /// Ends `input`, begun at `at`: the event it gives.
    fn end(ui: &mut Ui, at: (f32, f32), input: Input) -> Option<Event> {
        match input {
            Input::Space => ui.release_key(Key::Text(" ".into())),
            Input::Pointer => ui.pointer_release(at.0, at.1, PointerButton::Primary),
            Input::Enter | Input::EnterBeforeTheTurn => ui.key(Key::Enter),
        }
    }

    /// A yes given to one question never reaches the one that took its place, not even when
    /// both read the same and have the same number, as after a restart of athanor-sessiond.
    #[test]
    fn an_answer_to_one_question_never_reaches_the_next() {
        for input in INPUTS {
            let (service, _received) = service(state(Vec::new()));
            let mut page = Page::with(service.clone(), true);
            let mut ui = Ui::new("t", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &mut Look::plain());
            let _first = confirm(&service, "Headphones");
            assert_eq!(page.turn(&mut ui), Turn::Updated);
            ui.layout();
            let (_, Some(pair)) = buttons(&page) else {
                unreachable!("a yes to give")
            };
            let at = middle(&ui, pair);
            begin(&mut ui, pair, input);

            service.request(Request::Withdraw(1, Reason::Cancelled));
            let mut second = confirm(&service, "Headphones");
            if input == Input::EnterBeforeTheTurn {
                let event = end(&mut ui, at, input);
                assert!(event.is_some_and(|event| page.event(&mut ui, &event)));
                assert!(second.try_recv().is_err(), "{input:?}: answered");
                assert!(!page.wants_close(), "{input:?}");
            }
            page.turn(&mut ui);
            ui.layout();
            assert_eq!(ui.focus(), Some(buttons(&page).0), "{input:?}: the focus");
            if let Some(event) = end(&mut ui, at, input) {
                page.event(&mut ui, &event);
            }
            // Enter is a press of its own, on the new question's Cancel.
            let answer = second.try_recv().ok();
            let own = matches!(input, Input::Enter | Input::EnterBeforeTheTurn);
            assert_eq!(answer, own.then_some(false), "{input:?}: the answer");
        }
    }

    /// The same when a device that came has the page built again in the turn that shows the new
    /// question: what was begun on the first one's Pair is not carried to it.
    #[test]
    fn an_answer_never_reaches_the_next_question_through_a_page_built_again() {
        for input in [Input::Enter, Input::Space, Input::Pointer] {
            let (service, _received) = service(state(Vec::new()));
            let mut page = Page::with(service.clone(), true);
            let mut old = Ui::new("t", Theme::default(), false);
            page.build(&mut old, Ui::ROOT, &mut Look::plain());
            let _first = confirm(&service, "Headphones");
            assert_eq!(page.turn(&mut old), Turn::Updated);
            old.layout();
            let (_, Some(pair)) = buttons(&page) else {
                unreachable!("a yes to give")
            };
            let at = middle(&old, pair);
            begin(&mut old, pair, input);

            service.request(Request::Withdraw(1, Reason::Cancelled));
            let mut second = confirm(&service, "Headphones");
            service.follow(&Some(state(vec![device("Keyboard", false)])));
            assert_eq!(page.turn(&mut old), Turn::Rebuild);
            let mut new = Ui::new("t", Theme::default(), false);
            page.build(&mut new, Ui::ROOT, &mut Look::plain());
            new.carry(&old);
            new.layout();
            assert_eq!(new.focus(), Some(buttons(&page).0), "{input:?}: the focus");
            if let Some(event) = end(&mut new, at, input) {
                page.event(&mut new, &event);
            }
            let answer = second.try_recv().ok();
            let own = input == Input::Enter;
            assert_eq!(answer, own.then_some(false), "{input:?}: the answer");
        }
    }

    /// The same in the bar's popover, which is drawn again as a popover opened anew.
    #[test]
    fn an_answer_never_reaches_the_next_question_in_a_popover() {
        let name = "sal::bluetooth::tests::an_answer_never_reaches_the_next_question_in_a_popover";
        road::on_shell(name, |shell| {
            for input in [Input::Enter, Input::Space, Input::Pointer] {
                let (service, _received) = service(state(Vec::new()));
                let mut page = Page::with(service.clone(), true);
                let _first = confirm(&service, "Headphones");
                let mut ui = Ui::new("t", Theme::default(), false);
                page.build(&mut ui, Ui::ROOT, &mut Look::plain());
                let mut popover = road::Popover::new(shell);
                popover.show(shell, ui);
                let (_, Some(pair)) = buttons(&page) else {
                    unreachable!("a yes to give")
                };
                let old = popover.ui(shell);
                let at = middle(old, pair);
                begin(old, pair, input);

                service.request(Request::Withdraw(1, Reason::Cancelled));
                let mut second = confirm(&service, "Headphones");
                service.follow(&Some(state(vec![device("Keyboard", false)])));
                assert_eq!(page.turn(old), Turn::Rebuild);
                let mut ui = Ui::new("t", Theme::default(), false);
                page.build(&mut ui, Ui::ROOT, &mut Look::plain());
                popover.show(shell, ui);
                let new = popover.ui(shell);
                assert_eq!(new.focus(), Some(buttons(&page).0), "{input:?}: the focus");
                if let Some(event) = end(new, at, input) {
                    page.event(new, &event);
                }
                let answer = second.try_recv().ok();
                let own = input == Input::Enter;
                assert_eq!(answer, own.then_some(false), "{input:?}: the answer");
            }
        });
    }

    /// A press on a device's row neither answers the question that takes the list's place nor
    /// reaches the row behind it.
    #[test]
    fn a_press_on_a_row_never_answers_the_question_that_covers_it() {
        for input in [Input::Enter, Input::Space, Input::Pointer] {
            let (service, mut received) = service(state(vec![device("Keyboard", false)]));
            let mut page = Page::with(service.clone(), true);
            let mut ui = Ui::new("t", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &mut Look::plain());
            assert!(received.try_recv().is_ok(), "discovery starts");
            ui.layout();
            let row = ids(&page).rows[0].0;
            let at = middle(&ui, row);
            begin(&mut ui, row, input);
            let mut answer = confirm(&service, "Headphones");
            assert_eq!(page.turn(&mut ui), Turn::Updated);
            ui.layout();
            assert_eq!(ui.focus(), Some(buttons(&page).0), "{input:?}: the focus");
            if let Some(event) = end(&mut ui, at, input) {
                page.event(&mut ui, &event);
            }
            assert_ne!(answer.try_recv(), Ok(true), "{input:?}: a yes");
            assert!(received.try_recv().is_err(), "{input:?}: the row acted");
        }
    }

    #[test]
    fn cancel_or_closing_answers_no() {
        let (service, _received) = service(state(Vec::new()));
        let mut page = Page::with(service.clone(), true);
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        let mut answer = confirm(&service, "Headphones");
        assert!(!page.wants_open(), "the page is on screen");
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        let (cancel, _) = buttons(&page);
        let clicked = ui.activate(cancel);
        assert!(clicked.is_some_and(|event| page.event(&mut ui, &event)));
        assert_eq!(answer.try_recv(), Ok(false));
        assert!(!page.wants_close());
        // A second Enter meant for the question acts on nothing, the adapter's switch least of all.
        assert_eq!(ui.focus(), None);
        assert_eq!(ui.key(Key::Enter), None);

        // One withdrawn takes the keyboard with it too.
        let _answer = ask(&service, 9, agents::Kind::ConfirmPasskey, "Phone", "123456");
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert_eq!(ui.focus(), Some(buttons(&page).0));
        service.request(Request::Withdraw(9, Reason::Cancelled));
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert_eq!(ui.focus(), None);

        let mut answer = confirm(&service, "Headphones");
        page.dropped();
        assert_eq!(answer.try_recv(), Ok(false));
    }

    /// An answer in the turn a refusal and a device's new state came: the next `turn` still shows
    /// both.
    #[test]
    fn an_answer_hides_no_refusal_and_no_change_that_came_before_it() {
        let (service, _received) = service(state(vec![device("Keyboard", false)]));
        let mut page = Page::with(service.clone(), true);
        let _answer = confirm(&service, "Headphones");
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());

        service.follow(&Some(BluetoothState {
            refused: 1,
            ..state(vec![device("Keyboard", true)])
        }));
        let clicked = ui.activate(buttons(&page).0);
        assert!(clicked.is_some_and(|event| page.event(&mut ui, &event)));
        assert!(!ui.is_visible(ids(&page).prompt), "back to the list");
        assert!(page.changed());
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(ui.is_visible(ids(&page).failure.note), "the refusal");
        assert!(ids(&page).rows[0].1.connected, "the device's row");

        // With a device that came: the page built again shows it, and says the refusal.
        let _answer = confirm(&service, "Speaker");
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        service.follow(&Some(BluetoothState {
            refused: 2,
            ..state(vec![device("Keyboard", true), device("Mouse", false)])
        }));
        let clicked = ui.activate(buttons(&page).0);
        assert!(clicked.is_some_and(|event| page.event(&mut ui, &event)));
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
        let mut again = Ui::new("t", Theme::default(), false);
        page.build(&mut again, Ui::ROOT, &mut Look::plain());
        assert_eq!(ids(&page).rows.len(), 2);
        assert_eq!(
            again.announcement().map(|(text, _)| text.to_owned()),
            Some(tr("The action did not complete."))
        );
    }

    #[test]
    fn a_request_without_a_pairing_page_or_while_one_waits_is_declined() {
        let (service, _received) = service(state(Vec::new()));
        let mut alone = confirm(&service, "Headphones");
        assert_eq!(alone.try_recv(), Ok(false));
        let _page = Page::with(service.clone(), true);
        let _first = confirm(&service, "Headphones");
        let mut second = ask(&service, 2, agents::Kind::Pair, "Keyboard", "");
        assert_eq!(second.try_recv(), Ok(false));
    }

    #[test]
    fn settings_question_asks_without_digits_and_a_yes_keeps_the_page_open() {
        let (service, _received) = service(state(Vec::new()));
        let mut page = Page::with(service.clone(), true);
        let mut answer = ask(&service, 7, agents::Kind::Pair, "Phone", "");
        assert!(page.wants_open());
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        let (_, Some(pair)) = buttons(&page) else {
            unreachable!("a yes to give")
        };
        assert!(ui.is_visible(pair));
        assert_eq!(lines(&page, &ui), ["Pair with Phone?"]);
        assert_eq!(ui.description(pair), Some("Pair with Phone?"));
        let clicked = ui.activate(pair);
        assert!(clicked.is_some_and(|event| page.event(&mut ui, &event)));
        assert_eq!(answer.try_recv(), Ok(true));
        assert!(!page.wants_close(), "the digits come next");
    }

    #[test]
    fn a_withdrawal_names_its_prompt() {
        let (service, _received) = service(state(Vec::new()));
        let _page = Page::with(service.clone(), true);
        let mut answer = ask(&service, 3, agents::Kind::ConfirmPasskey, "Phone", "123456");
        service.request(Request::Withdraw(4, Reason::Cancelled));
        assert!(
            service.prompt.borrow().is_some(),
            "another prompt's withdrawal"
        );
        service.request(Request::Withdraw(3, Reason::DeviceGone));
        assert!(service.prompt.borrow().is_none());
        assert!(answer.try_recv().is_err(), "dropped: a no");
    }

    #[test]
    fn a_code_to_type_shows_without_pair_and_a_withdrawal_closes_the_prompt() {
        let (service, _received) = service(state(Vec::new()));
        let mut page = Page::with(service.clone(), true);
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        let _held = ask(&service, 5, agents::Kind::DisplayCode, "Keyboard", "000042");
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        let (prompt, note) = (ids(&page).prompt, ids(&page).failure.note);
        let (cancel, pair) = buttons(&page);
        assert!(ui.is_visible(prompt) && pair.is_none());
        assert_eq!(ui.focus(), Some(cancel));
        assert_eq!(
            lines(&page, &ui),
            [
                "Pairing with Keyboard",
                "000042",
                "Type this code on Keyboard, then press Enter there."
            ]
        );
        service.request(Request::Withdraw(5, Reason::Finished));
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(!ui.is_visible(prompt));
        assert!(!ui.is_visible(note));
    }

    #[test]
    fn a_pairing_that_failed_after_the_yes_shows_the_failure_note() {
        let (service, _received) = service(state(Vec::new()));
        let mut page = Page::with(service.clone(), true);
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        // No prompt is open after the digits were confirmed: the id names none.
        service.request(Request::Withdraw(8, Reason::Failed));
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(ui.is_visible(ids(&page).failure.note));
    }
}
