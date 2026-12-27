//! The Bluetooth page drawn with athanor-sal (doc_bar.md, BR3): the adapter's power, the paired
//! devices to connect and disconnect, and, on the bar's page, the devices nearby while the page
//! is on screen. A press on a nearby device asks athanor-sessiond, which owns the session's one
//! agent, to pair it (`os.athanor.Agents1.PairDevice`, doc_session_daemons.md SD24), and the
//! bar's page draws the prompts athanor-sessiond asks of the bar (`os.athanor.PairingPrompt1`).
//! The control center's page, [`Page::new`], pairs nothing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use athanor_sal::{Align, Event, Image, Kind, Ui, WidgetId, Wrap};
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
        self.prompt.replace(Some(Prompt {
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

/// The widgets of the page in the surface's [`Ui`].
struct Ids {
    list: WidgetId,
    power: WidgetId,
    paired: WidgetId,
    nearby_title: WidgetId,
    nearby: WidgetId,
    /// Each device's row, in the order of the state the page was built with: the paired ones,
    /// then the nearby ones.
    rows: Vec<(WidgetId, Device)>,
    /// How many of `rows` are paired.
    paired_rows: usize,
    /// Every device icon, from the [`Look`] of the build: `turn`, which has none, sets a row's
    /// new icon in place.
    icons: Vec<(&'static str, Option<Image>)>,
    prompt: WidgetId,
    title: WidgetId,
    code: WidgetId,
    note: WidgetId,
    cancel: WidgetId,
    confirm: WidgetId,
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
    /// The state and the failure the page shows last.
    seen: (u64, u64),
    /// A failure's note is on screen: a page built again, while the old one is, shows it too.
    noted: bool,
    /// A failure came with a rebuild: the surface drops the old page's [`Ui`] unannounced, so
    /// the page built again announces it.
    unheard: bool,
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
            unheard: false,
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
        let (paired_devices, nearby_devices) = self
            .service
            .state
            .borrow()
            .as_ref()
            .map(|state| (state.paired.clone(), state.nearby.clone()))
            .unwrap_or_default();
        let paired_rows = paired_devices.len();
        let icons = icon_images(look, bluetooth::ICONS);
        let nearby_devices = nearby_devices.into_iter().filter(|_| self.pairing);
        let rows = (paired_devices.into_iter().map(|device| (paired, device)))
            .chain(nearby_devices.map(|device| (nearby, device)))
            .map(|(list, device)| {
                // The kind's icon, then the name, as the GTK row's box.
                let name = device_name(&device);
                let icon = icon_image(&icons, device.icon);
                let row = ui.labelled_button(list, &name, icon, look.icon_size, &name);
                (row, device)
            })
            .collect();

        let prompt = column(ui, page);
        let title = ui.add(prompt, Kind::Label(String::new()));
        ui.set_text_style(title, heading());
        ui.set_wrap(title, Some(Wrap::default()));
        // The digits in the title's style: large enough to compare across the room.
        let code = ui.add(prompt, Kind::Label(String::new()));
        ui.set_text_style(code, heading());
        let note = ui.add(prompt, Kind::Label(String::new()));
        look.note(ui, note);
        ui.set_wrap(note, Some(Wrap::default()));
        let buttons = ui.add(prompt, Kind::Row);
        ui.set_align(buttons, [Align::End, Align::Fill]);
        let cancel = ui.add(buttons, Kind::Button(tr("Cancel")));
        let confirm = ui.add(buttons, Kind::Button(tr("Pair")));
        ui.set_visible(prompt, false);

        let failure = Failure::new(ui, page, look);
        if std::mem::take(&mut self.unheard) {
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
            title,
            code,
            note,
            cancel,
            confirm,
            failure,
        });
        if !self.shown && self.pairing {
            self.service.discovery(true);
        }
        self.shown = true;
        self.show(ui);
        page
    }

    /// Shows what changed since the last call: a new state or request, a device's new label,
    /// connection or icon in its row, and a failure as the note under the page. A device that
    /// came, went or moved asks for the page to be built again.
    pub fn turn(&mut self, ui: &mut Ui) -> Turn {
        let now = (self.service.states.get(), self.service.failures.get());
        if now == self.seen {
            return Turn::Unchanged;
        }
        let rebuild = self.ids.as_mut().is_some_and(|ids| {
            let state = self.service.state.borrow();
            let (paired, nearby) = state.as_ref().map_or((&[][..], &[][..]), |s| {
                (s.paired.as_slice(), s.nearby.as_slice())
            });
            let nearby = if self.pairing { nearby } else { &[] };
            if ids.paired_rows != paired.len()
                || !ids
                    .rows
                    .iter()
                    .map(|(_, d)| &d.path)
                    .eq(paired.iter().chain(nearby).map(|d| &d.path))
            {
                return true;
            }
            // The same devices: a new icon, label or connection is set in place.
            for ((id, shown), device) in ids.rows.iter_mut().zip(paired.iter().chain(nearby)) {
                if shown.icon != device.icon {
                    ui.set_image(*id, icon_image(&ids.icons, device.icon));
                }
                if shown != device {
                    let name = device_name(device);
                    ui.set_text(*id, &name);
                    ui.set_shown_text(*id, &name);
                    shown.clone_from(device);
                }
            }
            false
        });
        let failed = now.1 != self.seen.1;
        if rebuild {
            self.unheard |= failed && self.shown;
            return Turn::Rebuild;
        }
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
        self.unheard = false;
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
        self.unheard = false;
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
            Event::Clicked(id) if id == ids.confirm => self.finish(ui, true),
            Event::Clicked(id) if id == ids.cancel => self.finish(ui, false),
            Event::Clicked(id) => match ids.rows.iter().find(|(row, _)| *row == id) {
                Some((_, device)) => self.service.pressed(device),
                None => return false,
            },
            _ => return false,
        }
        true
    }

    /// The person answered the prompt: back to the list, and the surface closes once the digits
    /// are confirmed. A yes to the question whether to pair keeps it open for the digits.
    fn finish(&mut self, ui: &mut Ui, confirmed: bool) {
        let digits = self
            .service
            .prompt
            .borrow()
            .as_ref()
            .map(|p| p.confirm && !p.code.is_empty());
        let Some(digits) = digits else {
            return;
        };
        self.service.answer(confirmed);
        self.close = digits && confirmed;
        self.show(ui);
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
        let prompt = self
            .service
            .prompt
            .borrow()
            .clone()
            .filter(|_| self.pairing);
        let was_asking = ui.is_visible(ids.prompt);
        ui.set_visible(ids.list, prompt.is_none());
        ui.set_visible(ids.prompt, prompt.is_some());
        let Some(prompt) = prompt else {
            return;
        };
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
        // A screen reader reading Pair reads what it confirms: the device, the digits and the
        // instruction to compare them, as the GTK button's DescribedBy.
        let description = [title.as_str(), &prompt.code, &note]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        ui.set_text(ids.title, &title);
        ui.set_text(ids.code, &prompt.code);
        ui.set_text(ids.note, &note);
        ui.set_visible(ids.code, !prompt.code.is_empty());
        ui.set_visible(ids.note, !note.is_empty());
        ui.set_description(ids.confirm, Some(&description));
        ui.set_visible(ids.confirm, prompt.confirm);
        if !was_asking {
            ui.set_focus(Some(if prompt.confirm {
                ids.confirm
            } else {
                ids.cancel
            }));
        }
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
    use athanor_sal::Theme;

    use super::*;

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

    /// A device that connects, takes a new label or shows another icon keeps its row, which
    /// keeps the keyboard focus on the row the person just pressed; a device that comes, goes
    /// or moves builds the rows again (#1248).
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
                vec![mouse.clone(), device("Headphones", true)],
                "another order",
            ),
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
        let ids = ids(&page);
        let (list, prompt, pair) = (ids.list, ids.prompt, ids.confirm);
        assert!(!ui.is_visible(list) && ui.is_visible(prompt));
        assert_eq!(ui.focus(), Some(pair));
        assert_eq!(
            ui.description(pair),
            Some("Pair with Headphones? 123456 Pair only if Headphones shows the same number.")
        );
        let clicked = ui.activate(pair);
        assert!(clicked.is_some_and(|event| page.event(&mut ui, &event)));
        assert_eq!(answer.try_recv(), Ok(true));
        assert!(page.wants_close());
        assert!(ui.is_visible(list) && !ui.is_visible(prompt));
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
        let cancel = ids(&page).cancel;
        let clicked = ui.activate(cancel);
        assert!(clicked.is_some_and(|event| page.event(&mut ui, &event)));
        assert_eq!(answer.try_recv(), Ok(false));
        assert!(!page.wants_close());

        let mut answer = confirm(&service, "Headphones");
        page.dropped();
        assert_eq!(answer.try_recv(), Ok(false));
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
        let ids = ids(&page);
        let (code, note, pair) = (ids.code, ids.note, ids.confirm);
        assert!(ui.is_visible(pair) && !ui.is_visible(code) && !ui.is_visible(note));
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
        let ids = ids(&page);
        let (prompt, pair, cancel, title) = (ids.prompt, ids.confirm, ids.cancel, ids.title);
        let note = ids.failure.note;
        assert!(ui.is_visible(prompt) && !ui.is_visible(pair));
        assert_eq!(ui.focus(), Some(cancel));
        assert!(
            matches!(&ui.widget(title).kind, Kind::Label(text) if text == "Pairing with Keyboard")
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
