//! The network page drawn with athanor-sal (doc_bar.md, BR3): the wired state, the Wi-Fi list,
//! joining a network, VPN and airplane mode, as the GTK page shows them. The model in
//! athanor-services mirrors NetworkManager; this side draws its state and sends it the
//! person's commands.
//!
//! The page has no password field. A secured network is joined without its password, and
//! NetworkManager asks for it through the session's secret agent, athanor-polkit-agent
//! (doc_lock_and_prompts.md, LP12), on its own dimmed overlay.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use athanor_sal::{Event, Image, Kind, Ui, WidgetId};
use athanor_services::network::{self, Link, Network, NetworkCommand, NetworkState, Security, Vpn};
use tokio::sync::{mpsc, oneshot};

use super::widgets::{column, heading, icon_image, icon_images, switch_row, Failure, Look};
use super::Turn;
use crate::bridge;
use crate::i18n::{tr, tr_with};
use crate::Services;

/// The height of the Wi-Fi list's viewport, in logical pixels, on a surface that does not scroll.
const MAX_LIST_HEIGHT: f32 = 320.0;
/// The room that a row's focus ring takes around it, in logical pixels.
const RING: f32 = 3.0;

thread_local! {
    static SERVICE: RefCell<Option<Rc<Service>>> = const { RefCell::new(None) };
}

/// The network model of the process, which every page shows.
struct Service {
    commands: mpsc::UnboundedSender<NetworkCommand>,
    /// The model's last state, which `bridge::follow` keeps current; `None` while
    /// NetworkManager is away.
    state: RefCell<Option<NetworkState>>,
    /// Counts the states a page shows.
    states: Cell<u64>,
    /// Counts the actions that did not complete: the model refused them or had ended.
    failures: Cell<u64>,
}

impl Service {
    fn get(services: &Services) -> Rc<Service> {
        if let Some(service) = SERVICE.with(|cell| cell.borrow().clone()) {
            return service;
        }
        let (states, commands) = services.network.clone();
        let service = Rc::new(Service::new(commands));
        SERVICE.with(|cell| cell.replace(Some(service.clone())));
        // Weak: the thread-local owns the service.
        let weak = Rc::downgrade(&service);
        bridge::follow(states, move |state: &Option<NetworkState>| {
            let Some(service) = weak.upgrade() else {
                return;
            };
            let refused = |s: &Option<NetworkState>| s.as_ref().map(|s| s.refused);
            if let (Some(now), Some(before)) = (refused(state), refused(&service.state.borrow())) {
                if now != before {
                    service.failed();
                }
            }
            service.state.replace(state.clone());
            service.changed();
        });
        service
    }

    fn new(commands: mpsc::UnboundedSender<NetworkCommand>) -> Service {
        Service {
            commands,
            state: RefCell::new(None),
            states: Cell::new(0),
            failures: Cell::new(0),
        }
    }

    fn changed(&self) {
        self.states.set(self.states.get() + 1);
    }

    fn failed(&self) {
        self.failures.set(self.failures.get() + 1);
    }

    /// What athanor-osd answers of airplane mode: a refusal, or no answer, is a failure the
    /// page shows, and the switch goes back to the state.
    fn heard(self: &Rc<Self>, taken: Option<oneshot::Receiver<Result<(), String>>>) {
        let Some(taken) = taken else {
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
            tracing::warn!(error = %refused, "airplane mode was not set");
            if let Some(service) = weak.upgrade() {
                service.failed();
                service.changed();
            }
        });
    }

    fn send(&self, command: NetworkCommand) {
        if let Err(err) = self.commands.send(command) {
            tracing::warn!(
                "the network model did not take a command ({})",
                err.to_string()
            );
            // The channel is unbounded, so a send fails only when the model has ended: the
            // action did not complete, as for a refusal, and the page shows the state again.
            self.failed();
            self.changed();
        }
    }

    /// Asks for a scan, which is no action of the person: one that is not taken is not said.
    fn scan(&self) {
        if self.commands.send(NetworkCommand::Scan).is_err() {
            tracing::warn!("the network model ended; no scan is asked for");
        }
    }

    fn switch_vpn(&self, vpn: &Vpn, on: bool) {
        match (&vpn.active, on) {
            (None, true) => self.send(NetworkCommand::Activate {
                connection: vpn.connection.clone(),
                device: "/".to_owned(),
                specific: "/".to_owned(),
            }),
            (Some(active), false) => self.send(NetworkCommand::Deactivate(active.clone())),
            _ => {}
        }
    }
}

/// Whether pressing a network's row can join it: a security the secret agent can ask for, or
/// a connection already saved or active.
fn usable(network: &Network) -> bool {
    network.security != Security::Other || network.saved.is_some() || network.active.is_some()
}

/// A network row's name: its label, and what the person needs to know before pressing it.
fn network_name(network: &Network) -> String {
    match (network.link, network.security) {
        (Link::Connected, _) => tr_with("{network}, connected", "network", &network.label),
        (Link::Connecting, _) => tr_with("{network}, connecting", "network", &network.label),
        _ if !usable(network) => tr_with("{network}, needs Settings", "network", &network.label),
        (_, Security::Personal { .. }) => tr_with("{network}, secured", "network", &network.label),
        _ => network.label.clone(),
    }
}

/// The networks the rows show, each with the icon of its strength and the strength left out: a
/// row is set again when its icon or anything else changes, not on every strength update of an
/// access point.
fn shape(state: Option<&NetworkState>) -> (String, Vec<(&'static str, Network)>) {
    let Some(wifi) = state.and_then(|state| state.wifi.as_ref()) else {
        return (String::new(), Vec::new());
    };
    let networks = wifi.networks.iter().map(|network| {
        let icon = network::signal_icon(network.strength);
        (
            icon,
            Network {
                strength: 0,
                ..network.clone()
            },
        )
    });
    (wifi.device.clone(), networks.collect())
}

/// The widgets of the page in the surface's [`Ui`].
struct Ids {
    wired: WidgetId,
    wifi: WidgetId,
    /// The line under the Wi-Fi switch that says why it cannot turn on.
    blocked: WidgetId,
    /// The line in the list's place while it has no network.
    empty: WidgetId,
    /// The list of the networks: its viewport where it has one.
    networks: WidgetId,
    vpns: WidgetId,
    /// `None` on a page whose surface has its own airplane control.
    airplane: Option<WidgetId>,
    /// The Wi-Fi device and each network's row, in the order of [`Page::wanted`].
    device: String,
    rows: Vec<(WidgetId, Network)>,
    /// The icon of each row's strength.
    icons: Vec<&'static str>,
    /// Every icon of a strength, from the [`Look`] of the build: `turn`, which has none, sets
    /// a row's new icon in place.
    strengths: Vec<(&'static str, Option<Image>)>,
    vpn_rows: Vec<(WidgetId, Vpn)>,
    failure: Failure,
}

/// What an event of the page's widgets asks for.
enum Hit {
    Wifi(WidgetId),
    Airplane(WidgetId),
    Vpn(Vpn, WidgetId),
    Network(Network, String),
}

/// The network page: one per surface, over the one model of the process. The surface adds it
/// to its widgets with [`Page::build`], calls [`Page::turn`] in each turn of its loop and hands
/// it every event with [`Page::event`].
pub struct Page {
    service: Rc<Service>,
    airplane_switch: bool,
    /// The state the page shows, and the last failure it said, or let go while off screen. One
    /// that comes with a rebuild waits for the page built again: the surface drops the old
    /// page's [`Ui`] unannounced.
    seen: (u64, u64),
    /// A failure's note is on screen: a page built again, while the old one is, shows it too.
    noted: bool,
    ids: Option<Ids>,
    /// Whether the page is on screen: built, and not closed since.
    shown: bool,
    /// Whether this opening asked for a scan. The first state may come after the page is built.
    scanned: bool,
}

impl Page {
    /// The page with its airplane switch.
    pub fn new(services: &Services) -> Page {
        Page::with(Service::get(services), true)
    }

    /// The page of a surface that has its own airplane control, as the control center: this
    /// switch asks athanor-osd, which leaves the Bluetooth of a connected keyboard on, where
    /// a panel's tile has the kernel block every radio. That surface scrolls the whole page, so
    /// its list has no viewport.
    pub fn without_airplane(services: &Services) -> Page {
        Page::with(Service::get(services), false)
    }

    fn with(service: Rc<Service>, airplane_switch: bool) -> Page {
        Page {
            service,
            airplane_switch,
            seen: (0, 0),
            noted: false,
            ids: None,
            shown: false,
            scanned: false,
        }
    }

    /// Whether the model changed since the page last showed it: the surface calls
    /// [`Page::turn`] then.
    pub fn changed(&self) -> bool {
        (self.service.states.get(), self.service.failures.get()) != self.seen
    }

    /// Adds the page's widgets as a column under `parent`, showing the model's state, and
    /// returns the column, its rows with `look`'s icons. A page built again, in a new [`Ui`],
    /// leaves the old one's widgets.
    pub fn build(&mut self, ui: &mut Ui, parent: WidgetId, look: &mut Look) -> WidgetId {
        let page = column(ui, parent);
        let list = column(ui, page);
        let title = ui.add(list, Kind::Label(tr("Network")));
        ui.set_text_style(title, heading());
        let wired = ui.add(list, Kind::Label(String::new()));
        look.note(ui, wired);
        // Its text changes on its own, and the controls beside it stay the same.
        ui.set_key(wired, "wired");
        let wifi = switch_row(ui, list, &tr("Wi-Fi"), false);
        // Blocked in a page built again, it keeps the focus from the control the view starts on.
        ui.set_key(wifi, "wifi");
        let blocked = ui.add(list, Kind::Label(tr("Turned off by the hardware switch")));
        look.note(ui, blocked);
        ui.set_visible(blocked, false);
        let empty = ui.add(list, Kind::Label(tr("No networks found")));
        look.note(ui, empty);
        ui.set_visible(empty, false);
        // A viewport inside a page that scrolls would keep the wheel from the page.
        let (shown, networks) = if self.airplane_switch {
            let scroll = ui.scroll(list, MAX_LIST_HEIGHT);
            ui.set_natural_height(scroll, true);
            // The viewport cuts what a row draws outside itself.
            let inset = ui.inline(scroll, [RING; 2]);
            (scroll, column(ui, inset))
        } else {
            let networks = column(ui, list);
            (networks, networks)
        };
        let vpns = column(ui, list);
        let airplane = self
            .airplane_switch
            .then(|| switch_row(ui, list, &tr("Airplane mode"), false));
        ui.set_visible(wired, false);
        ui.set_visible(wifi, false);

        let (device, wanted, wanted_vpns) = self.wanted();
        let strengths = icon_images(look, (0..=u8::MAX).map(network::signal_icon));
        let icons = wanted.iter().map(|(icon, _)| *icon).collect();
        let rows = wanted
            .into_iter()
            .map(|(icon, network)| {
                // The strength's icon, then the name, as the GTK row's box.
                let name = network_name(&network);
                let icon = icon_image(&strengths, icon);
                let row = ui.labelled_button(networks, &name, icon, look.icon_size, &name);
                ui.set_key(row, &network.ssid);
                ui.set_sensitive(row, usable(&network));
                (row, network)
            })
            .collect();
        let vpn_rows = wanted_vpns
            .into_iter()
            .map(|vpn| {
                let row = switch_row(ui, vpns, &vpn.label, vpn.link != Link::Idle);
                ui.set_key(row, &vpn.connection);
                (row, vpn)
            })
            .collect();

        let failure = Failure::new(ui, page, look);
        if self.shown && self.service.failures.get() != self.seen.1 {
            self.noted |= failure.show(ui);
        } else if self.noted {
            failure.restore(ui);
        }
        self.ids = Some(Ids {
            wired,
            wifi,
            blocked,
            empty,
            networks: shown,
            vpns,
            airplane,
            device,
            rows,
            icons,
            strengths,
            vpn_rows,
            failure,
        });
        self.shown = true;
        self.show(ui);
        page
    }

    /// The Wi-Fi device, its networks and the VPNs to show. While the page is on screen
    /// they keep the order of their rows, whatever the model's becomes, and one that came since
    /// is after the others of its list. The next opening has the model's order.
    fn wanted(&self) -> (String, Vec<(&'static str, Network)>, Vec<Vpn>) {
        let state = self.service.state.borrow();
        let (device, mut networks) = shape(state.as_ref());
        let mut vpns = state
            .as_ref()
            .map(|state| state.vpns.clone())
            .unwrap_or_default();
        if let Some(ids) = self.ids.as_ref().filter(|_| self.shown) {
            networks.sort_by_key(|(_, network)| {
                let place = ids.rows.iter().position(|(_, n)| n.ssid == network.ssid);
                place.unwrap_or(usize::MAX)
            });
            vpns.sort_by_key(|vpn| {
                let mut rows = ids.vpn_rows.iter();
                let place = rows.position(|(_, v)| v.connection == vpn.connection);
                place.unwrap_or(usize::MAX)
            });
        }
        (device, networks, vpns)
    }

    /// Shows what changed since the last call: a new state, and a failure as the
    /// note under the page. A network or a VPN that came or went asks for the page to be
    /// built again; a network's new strength, link or saved connection only sets its row, and
    /// a VPN that connects or disconnects only sets its switch, which keeps the keyboard focus
    /// on the control the person just pressed. The page is also built again when a network or the
    /// Wi-Fi switch can no longer be used, or can again: made insensitive in place, it would hand
    /// the focus to another control, which a key on its way would act on. A page built again
    /// gives it to none, and back to the same control once that works.
    pub fn turn(&mut self, ui: &mut Ui) -> Turn {
        let now = (self.service.states.get(), self.service.failures.get());
        if now == self.seen {
            return Turn::Unchanged;
        }
        let (device, wanted, vpns) = self.wanted();
        let blocked = self
            .service
            .state
            .borrow()
            .as_ref()
            .is_some_and(|state| state.hardware_blocked);
        let rebuild = self.ids.as_mut().is_some_and(|ids| {
            if ids.device != device
                || ui.is_sensitive(ids.wifi) == blocked
                || !ids
                    .rows
                    .iter()
                    .map(|(_, n)| (&n.ssid, usable(n)))
                    .eq(wanted.iter().map(|(_, n)| (&n.ssid, usable(n))))
                || !ids
                    .vpn_rows
                    .iter()
                    .map(|(_, v)| (&v.connection, &v.label))
                    .eq(vpns.iter().map(|v| (&v.connection, &v.label)))
            {
                return true;
            }
            let rows = ids.rows.iter_mut().zip(&mut ids.icons);
            for (((row, shown), icon), (now_icon, network)) in rows.zip(wanted) {
                if *icon != now_icon {
                    ui.set_image(*row, icon_image(&ids.strengths, now_icon));
                    *icon = now_icon;
                }
                if *shown != network {
                    let name = network_name(&network);
                    ui.set_text(*row, &name);
                    ui.set_shown_text(*row, &name);
                    *shown = network;
                }
            }
            false
        });
        if rebuild {
            return Turn::Rebuild;
        }
        let failed = now.1 != self.seen.1;
        self.show(ui);
        if let (true, Some(ids)) = (failed, &self.ids) {
            self.noted |= ids.failure.show(ui);
        }
        Turn::Updated
    }

    /// The page left the screen: a note says nothing of the actions to come.
    pub fn closed(&mut self, ui: &mut Ui) {
        self.shown = false;
        self.scanned = false;
        self.noted = false;
        if let Some(ids) = &self.ids {
            ids.failure.hide(ui);
        }
    }

    /// The surface dropped the [`Ui`] that held the page, as a popover that closed: the page
    /// leaves the screen as [`Page::closed`] says, with no widgets left to set.
    pub fn dropped(&mut self) {
        self.shown = false;
        self.scanned = false;
        self.noted = false;
        self.ids = None;
    }

    /// Takes `event` if it is one of the page's widgets': whether it was.
    pub fn event(&mut self, ui: &mut Ui, event: &Event) -> bool {
        let Some(ids) = &self.ids else {
            return false;
        };
        let hit = match *event {
            Event::Toggled(id) if id == ids.wifi => Hit::Wifi(id),
            Event::Toggled(id) if Some(id) == ids.airplane => Hit::Airplane(id),
            Event::Toggled(id) => match ids.vpn_rows.iter().find(|(row, _)| *row == id) {
                Some((_, vpn)) => Hit::Vpn(vpn.clone(), id),
                None => return false,
            },
            Event::Clicked(id) => match ids.rows.iter().find(|(row, _)| *row == id) {
                Some((_, network)) => Hit::Network(network.clone(), ids.device.clone()),
                None => return false,
            },
            _ => return false,
        };
        match hit {
            Hit::Wifi(id) => {
                self.service
                    .send(NetworkCommand::Wireless(ui.is_active(id)));
            }
            Hit::Airplane(id) => {
                self.service.heard(bridge::set_airplane(ui.is_active(id)));
            }
            Hit::Vpn(vpn, id) => self.service.switch_vpn(&vpn, ui.is_active(id)),
            Hit::Network(network, device) => self.pressed(&network, &device),
        }
        true
    }

    /// A network's row was pressed: a connected one disconnects, a saved one activates, an open
    /// or a personal one joins; NetworkManager asks the secret agent for a personal one's
    /// password.
    fn pressed(&mut self, network: &Network, device: &str) {
        let service = &self.service;
        if let Some(active) = &network.active {
            service.send(NetworkCommand::Deactivate(active.clone()));
        } else if let Some(saved) = &network.saved {
            service.send(NetworkCommand::Activate {
                connection: saved.clone(),
                device: device.to_owned(),
                specific: network.access_point.clone(),
            });
        } else {
            match network.security {
                Security::Open | Security::Personal { .. } => {
                    service.send(NetworkCommand::Join {
                        network: network.clone(),
                    });
                }
                Security::Other => {}
            }
        }
    }

    fn show(&mut self, ui: &mut Ui) {
        self.seen = (self.service.states.get(), self.service.failures.get());
        if let Some(ids) = &mut self.ids {
            let state = self.service.state.borrow();
            if let Some(airplane) = ids.airplane {
                // Without NetworkManager too: a press then is refused, and the switch goes back.
                ui.set_active(airplane, state.as_ref().is_some_and(|s| s.airplane));
            }
            if let Some(state) = state.as_ref() {
                match state.wired {
                    Some(true) => ui.set_text(ids.wired, &tr("Wired: connected")),
                    Some(false) => ui.set_text(ids.wired, &tr("Wired: not connected")),
                    None => None,
                };
                ui.set_visible(ids.wired, state.wired.is_some());
                ui.set_visible(ids.wifi, state.wifi.is_some());
                ui.set_active(ids.wifi, state.wifi.as_ref().is_some_and(|w| w.enabled));
                // The switch of the computer itself: nothing here turns the radio on until the
                // person moves it.
                let blocked = state.hardware_blocked;
                let why = tr("Turned off by the hardware switch");
                ui.set_sensitive(ids.wifi, !blocked);
                ui.set_description(ids.wifi, blocked.then_some(why.as_str()));
                ui.set_visible(ids.blocked, blocked && state.wifi.is_some());
                let on = !blocked && state.wifi.as_ref().is_some_and(|w| w.enabled);
                ui.set_visible(ids.empty, on && ids.rows.is_empty());
                // The networks are of NetworkManager's last scan, which can be minutes old.
                if on && self.shown && !self.scanned {
                    self.scanned = true;
                    self.service.scan();
                }
                ui.set_visible(ids.networks, !ids.rows.is_empty());
                ui.set_visible(ids.vpns, !ids.vpn_rows.is_empty());
                // The rows are those of the state's VPNs: `turn` asks for a rebuild otherwise. A
                // switch press reads the active connection kept here.
                for (row, shown) in &mut ids.vpn_rows {
                    let mut vpns = state.vpns.iter();
                    if let Some(vpn) = vpns.find(|vpn| vpn.connection == shown.connection) {
                        ui.set_active(*row, vpn.link != Link::Idle);
                        *shown = vpn.clone();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use athanor_sal::{Image, Theme};
    use athanor_services::network::Wifi;

    use super::*;
    use crate::sal::road;

    fn network(label: &str, security: Security) -> Network {
        Network {
            ssid: label.as_bytes().to_vec(),
            label: label.to_owned(),
            strength: 70,
            security,
            access_point: format!("/ap/{label}"),
            link: Link::Idle,
            active: None,
            saved: None,
        }
    }

    fn state(networks: Vec<Network>, vpns: Vec<Vpn>) -> NetworkState {
        NetworkState {
            wired: Some(false),
            wifi: Some(Wifi {
                device: "/dev/wlan0".to_owned(),
                enabled: true,
                networks,
            }),
            vpns,
            airplane: false,
            hardware_blocked: false,
            refused: 0,
        }
    }

    fn vpn(label: &str, active: Option<&str>) -> Vpn {
        Vpn {
            connection: format!("/vpn/{label}"),
            label: label.to_owned(),
            active: active.map(str::to_owned),
            link: if active.is_some() {
                Link::Connected
            } else {
                Link::Idle
            },
        }
    }

    fn opened(state: NetworkState) -> (Page, mpsc::UnboundedReceiver<NetworkCommand>, Ui) {
        let (commands, received) = mpsc::unbounded_channel();
        let service = Service::new(commands);
        service.state.replace(Some(state));
        service.changed();
        let mut page = Page::with(Rc::new(service), true);
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        (page, received, ui)
    }

    /// The page without the scan its opening asks for, which has a test of its own.
    fn page(state: NetworkState) -> (Page, mpsc::UnboundedReceiver<NetworkCommand>, Ui) {
        let (page, mut received, ui) = opened(state);
        while received.try_recv().is_ok() {}
        (page, received, ui)
    }

    /// The labels on screen.
    fn labels(ui: &Ui) -> Vec<String> {
        let mut found = Vec::new();
        let mut stack = vec![Ui::ROOT];
        while let Some(id) = stack.pop() {
            if !ui.is_visible(id) {
                continue;
            }
            let widget = ui.widget(id);
            if let Kind::Label(text) = &widget.kind {
                found.push(text.clone());
            }
            stack.extend(widget.children.iter().copied());
        }
        found
    }

    fn click(page: &mut Page, ui: &mut Ui, id: WidgetId) {
        let event = ui.activate(id);
        assert!(event.is_some_and(|event| page.event(ui, &event)));
    }

    fn ids(page: &Page) -> &Ids {
        match &page.ids {
            Some(ids) => ids,
            None => unreachable!("built"),
        }
    }

    #[test]
    fn a_row_shows_the_icon_of_its_strength_before_its_name() {
        let mut strong = network("Athanor Lab", Security::Open);
        strong.strength = 90;
        let (mut page, _received, _) = page(state(vec![strong], vec![]));
        let asked = Rc::new(RefCell::new(Vec::new()));
        let mut look = Look {
            icon: Box::new({
                let asked = asked.clone();
                move |name| {
                    asked.borrow_mut().push(name);
                    // The excellent icon alone has an image: the row's tells which it shows.
                    (name == "network-wireless-signal-excellent-symbolic")
                        .then(|| Image::from_rgba8(1, 1, vec![0; 4]).ok())
                        .flatten()
                }
            }),
            ..Look::plain()
        };
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut look);
        assert!(asked
            .borrow()
            .contains(&"network-wireless-signal-excellent-symbolic"));
        assert_eq!(asked.borrow().len(), 5, "each icon of a strength, once");
        let row = ids(&page).rows[0].0;
        assert!(matches!(
            &ui.widget(row).kind,
            Kind::LabelledButton { image: Some(_), text, .. } if text == "Athanor Lab"
        ));
    }

    #[test]
    fn the_rows_are_built_from_the_state_in_its_order() {
        let mut lab = network("Athanor Lab", Security::Personal { sae: false });
        lab.link = Link::Connected;
        lab.active = Some("/active/lab".to_owned());
        let state = state(
            vec![
                lab,
                network("Corner Café", Security::Open),
                network("Home Network", Security::Personal { sae: false }),
                network("Odd", Security::Other),
            ],
            vec![vpn("Office VPN", None)],
        );
        let (page, _received, mut ui) = page(state);
        let ids = ids(&page);
        let names: Vec<_> = ids
            .rows
            .iter()
            .map(|(row, _)| match &ui.widget(*row).kind {
                Kind::LabelledButton { label, text, .. } if label == text => text.clone(),
                _ => unreachable!("a button named by its text"),
            })
            .collect();
        assert_eq!(
            names,
            [
                "Athanor Lab, connected",
                "Corner Café",
                "Home Network, secured",
                "Odd, needs Settings"
            ]
        );
        assert!(!ui.is_sensitive(ids.rows[3].0));
        assert!(ui.is_visible(ids.wifi) && ui.is_active(ids.wifi));
        assert!(ui.is_visible(ids.wired));
        assert_eq!(ui.widget(ids.wired).text_style(), &Look::plain().caption);
        ui.layout();
        assert!(
            ui.widget(ids.networks).rect.h < MAX_LIST_HEIGHT,
            "as tall as its rows"
        );
        // The focus ring is drawn around the row, and the list cuts what is outside it.
        let (list, row) = (ui.widget(ids.networks).rect, ui.widget(ids.rows[0].0).rect);
        assert!(row.x - list.x >= RING && row.y - list.y >= RING);
        assert!(list.x + list.w - row.x - row.w >= RING);
        assert!(
            matches!(&ui.widget(ids.vpn_rows[0].0).kind, Kind::Switch { label, .. } if label == "Office VPN")
        );
    }

    #[test]
    fn the_wheel_over_a_network_moves_a_page_that_its_surface_scrolls() {
        let (commands, _received) = mpsc::unbounded_channel();
        let service = Service::new(commands);
        let networks = (0..40).map(|n| network(&format!("Network {n}"), Security::Open));
        service
            .state
            .replace(Some(state(networks.collect(), vec![])));
        let mut page = Page::with(Rc::new(service), false);
        let mut ui = Ui::new("t", Theme::default(), false);
        let view = ui.scroll(Ui::ROOT, 400.0);
        page.build(&mut ui, view, &mut Look::plain());
        ui.layout();
        let (wifi, row) = (ids(&page).wifi, ui.widget(ids(&page).rows[0].0).rect);
        let before = ui.widget(wifi).rect.y;
        assert!(ui.pointer_axis(row.x + 5.0, row.y + 5.0, 50.0));
        ui.layout();
        assert_eq!(ui.widget(wifi).rect.y, before - 50.0);
    }

    /// The refusal of a press on the first row of a long page is not below what is on screen,
    /// whether the page stays or is built again.
    #[test]
    fn a_refusal_is_in_view_on_a_page_that_its_surface_scrolls() {
        let (commands, _received) = mpsc::unbounded_channel();
        let service = Service::new(commands);
        let networks = |count: usize| {
            let networks = (0..count).map(|n| network(&format!("Network {n}"), Security::Open));
            Some(state(networks.collect(), vec![]))
        };
        service.state.replace(networks(40));
        let mut page = Page::with(Rc::new(service), false);
        let build = |page: &mut Page| {
            let mut ui = Ui::new("t", Theme::default(), false);
            let view = ui.scroll(Ui::ROOT, 400.0);
            page.build(&mut ui, view, &mut Look::plain());
            (ui, view)
        };
        let in_view = |page: &Page, ui: &mut Ui, view: WidgetId| {
            ui.layout();
            let (note, view) = (ids(page).failure.note, ui.widget(view).rect);
            let r = ui.widget(note).rect;
            // Beside the scroll, or in the part of it that shows.
            let whole = ui.widget(Ui::ROOT).rect;
            ui.is_visible(note)
                && r.y >= view.y
                && r.bottom() <= whole.bottom()
                && whole.h < view.h + 100.0
        };
        let (mut ui, view) = build(&mut page);
        page.service.failed();
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(in_view(&page, &mut ui, view), "the page stays");

        page.closed(&mut ui);
        let (mut ui, _) = build(&mut page);
        page.service.failed();
        page.service.state.replace(networks(39));
        page.service.changed();
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
        let (mut again, view) = build(&mut page);
        again.carry(&ui);
        assert!(in_view(&page, &mut again, view), "the page is built again");
    }

    #[test]
    fn a_press_on_an_open_saved_or_connected_network_sends_the_command() {
        let mut saved = network("Saved", Security::Personal { sae: false });
        saved.saved = Some("/conn/saved".to_owned());
        let mut up = network("Up", Security::Open);
        up.active = Some("/active/up".to_owned());
        let (mut page, mut received, mut ui) = page(state(
            vec![network("Cafe", Security::Open), saved, up],
            vec![],
        ));
        let rows: Vec<_> = ids(&page).rows.iter().map(|(row, _)| *row).collect();
        click(&mut page, &mut ui, rows[0]);
        assert!(matches!(
            received.try_recv(),
            Ok(NetworkCommand::Join { .. })
        ));
        click(&mut page, &mut ui, rows[1]);
        match received.try_recv() {
            Ok(NetworkCommand::Activate {
                connection,
                device,
                specific,
            }) => assert_eq!(
                (connection.as_str(), device.as_str(), specific.as_str()),
                ("/conn/saved", "/dev/wlan0", "/ap/Saved")
            ),
            other => unreachable!("an activation, not {other:?}"),
        }
        click(&mut page, &mut ui, rows[2]);
        assert!(matches!(
            received.try_recv(),
            Ok(NetworkCommand::Deactivate(active)) if active == "/active/up"
        ));
    }

    /// The computer's own switch keeps the radio off: the Wi-Fi switch says why it does nothing,
    /// and works again when that switch lets it.
    #[test]
    fn the_page_says_that_the_hardware_switch_keeps_wifi_off() {
        let why = tr("Turned off by the hardware switch");
        let with = |blocked: bool| {
            let mut state = state(vec![], vec![]);
            state.hardware_blocked = blocked;
            if let Some(wifi) = &mut state.wifi {
                wifi.enabled = !blocked;
            }
            state
        };
        let (mut page, _received, mut ui) = page(with(true));
        let wifi = ids(&page).wifi;
        assert!(ui.is_visible(wifi));
        assert!(labels(&ui).contains(&why), "{:?}", labels(&ui));
        assert!(!ui.is_sensitive(wifi));
        assert_eq!(ui.description(wifi), Some(why.as_str()));

        page.service.state.replace(Some(with(false)));
        let ui = drawn_again(&mut page, &mut ui);
        let wifi = ids(&page).wifi;
        assert!(!labels(&ui).contains(&why));
        assert!(ui.is_sensitive(wifi));
        assert_eq!(ui.description(wifi), None);
    }

    /// The page drawn again for the state its model has now, in a view that starts on another
    /// control, as the surfaces do at [`Turn::Rebuild`].
    fn drawn_again(page: &mut Page, ui: &mut Ui) -> Ui {
        page.service.changed();
        assert_eq!(page.turn(ui), Turn::Rebuild);
        let mut again = Ui::new("t", Theme::default(), false);
        let back = again.add(Ui::ROOT, Kind::Button("Back".to_owned()));
        page.build(&mut again, Ui::ROOT, &mut Look::plain());
        again.set_focus(Some(back));
        again.carry(ui);
        again
    }

    /// A key meant for the Wi-Fi switch as the computer's own switch blocks it acts on no other
    /// control, whatever the page shows next, and the focus is on it again once it works.
    #[test]
    fn the_blocked_wifi_switch_gives_the_focus_to_no_control_and_has_it_back() {
        let with = |networks: Vec<Network>, blocked: bool| {
            let mut state = state(networks, vec![vpn("Office VPN", None)]);
            state.hardware_blocked = blocked;
            state
        };
        let lab = || vec![network("Lab", Security::Open)];
        let (mut page, _received, mut ui) = page(with(lab(), false));
        ui.set_focus(Some(ids(&page).wifi));

        page.service.state.replace(Some(with(lab(), true)));
        let mut ui = drawn_again(&mut page, &mut ui);
        assert_eq!(ui.focus(), None, "blocked, the networks still there");
        page.service.state.replace(Some(with(vec![], true)));
        let mut ui = drawn_again(&mut page, &mut ui);
        assert_eq!(ui.focus(), None, "then the networks leave");
        page.service.state.replace(Some(with(vec![], false)));
        let ui = drawn_again(&mut page, &mut ui);
        assert_eq!(ui.focus(), Some(ids(&page).wifi), "it works again");
    }

    /// A key meant for a network that now needs Settings does not join the one beside it.
    #[test]
    fn a_network_that_needs_settings_gives_the_focus_to_no_other() {
        let with = |security| {
            let networks = vec![network("Lab", security), network("Cafe", Security::Open)];
            state(networks, vec![])
        };
        let (mut page, _received, mut ui) = page(with(Security::Open));
        ui.set_focus(Some(ids(&page).rows[0].0));
        page.service.state.replace(Some(with(Security::Other)));
        let mut ui = drawn_again(&mut page, &mut ui);
        assert!(!ui.is_sensitive(ids(&page).rows[0].0));
        assert_eq!(ui.focus(), None);
        page.service.state.replace(Some(with(Security::Open)));
        let ui = drawn_again(&mut page, &mut ui);
        assert_eq!(ui.focus(), Some(ids(&page).rows[0].0));
    }

    #[test]
    fn a_list_with_no_network_says_so_while_wifi_is_on() {
        let none = tr("No networks found");
        let (mut page, _received, mut ui) = page(state(vec![], vec![]));
        assert!(labels(&ui).contains(&none), "{:?}", labels(&ui));

        let mut off = state(vec![], vec![]);
        if let Some(wifi) = &mut off.wifi {
            wifi.enabled = false;
        }
        page.service.state.replace(Some(off));
        page.service.changed();
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(!labels(&ui).contains(&none), "Wi-Fi is off");

        let mut wired = state(vec![], vec![]);
        wired.wifi = None;
        let (_page, _received, ui) = opened(wired);
        assert!(!labels(&ui).contains(&none), "no Wi-Fi device");
        let (_page, _received, ui) = opened(state(vec![network("Cafe", Security::Open)], vec![]));
        assert!(!labels(&ui).contains(&none));
    }

    /// The list is NetworkManager's last one, which can be minutes old: each opening asks for a
    /// new scan, and a page built again while it is on screen does not.
    #[test]
    fn each_opening_asks_for_a_scan() {
        let cafe = || state(vec![network("Cafe", Security::Open)], vec![]);
        let build = |page: &mut Page| {
            let mut ui = Ui::new("t", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        };
        let (mut page, mut received, _) = opened(cafe());
        assert!(matches!(received.try_recv(), Ok(NetworkCommand::Scan)));
        build(&mut page);
        assert!(received.try_recv().is_err(), "still on screen");
        page.dropped();
        build(&mut page);
        assert!(matches!(received.try_recv(), Ok(NetworkCommand::Scan)));

        let mut off = cafe();
        if let Some(wifi) = &mut off.wifi {
            wifi.enabled = false;
        }
        let (_page, mut received, _) = opened(off);
        assert!(received.try_recv().is_err(), "Wi-Fi is off");

        // The model's first state comes after the first page of the process is built.
        let (commands, mut received) = mpsc::unbounded_channel();
        let mut page = Page::with(Rc::new(Service::new(commands)), true);
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        assert!(received.try_recv().is_err(), "no state, no Wi-Fi device");
        page.service.state.replace(Some(state(vec![], vec![])));
        page.service.changed();
        assert_eq!(page.turn(&mut ui), Turn::Rebuild, "the device came");
        build(&mut page);
        assert!(matches!(received.try_recv(), Ok(NetworkCommand::Scan)));
    }

    /// The line about the cable changes on its own, over controls that stay the same.
    #[test]
    fn a_cable_plugged_in_leaves_the_controls_the_same() {
        crate::sal::keeps_its_controls(|plugged| {
            let networks = vec![network("Home", Security::Open)];
            let mut state = state(networks, vec![vpn("Office VPN", None)]);
            state.wired = Some(plugged);
            let (page, _received, ui) = page(state);
            let ids = ids(&page);
            let airplane = ids.airplane.expect("the page's own switch");
            let controls = vec![ids.wifi, ids.rows[0].0, ids.vpn_rows[0].0, airplane];
            (ui, controls)
        });
    }

    #[test]
    fn a_secured_network_is_joined_without_its_password() {
        let (mut page, mut received, mut ui) = page(state(
            vec![network("Home Network", Security::Personal { sae: false })],
            vec![],
        ));
        let rows = ui.len();
        let row = ids(&page).rows[0].0;
        click(&mut page, &mut ui, row);
        // The join goes at once: NetworkManager asks athanor-polkit-agent for the password.
        match received.try_recv() {
            Ok(NetworkCommand::Join { network }) => assert_eq!(network.label, "Home Network"),
            other => unreachable!("a join, not {other:?}"),
        }
        assert_eq!(ui.len(), rows, "no prompt is added to the page");
        assert!(ui.is_visible(row));
    }

    #[test]
    fn a_note_shown_stays_in_the_page_built_again_until_its_surface_closes() {
        let note = |page: &Page, ui: &Ui| ui.is_visible(ids(page).failure.note);
        let home = || network("Home Network", Security::Open);
        let (mut page, _received, mut ui) = page(state(vec![home()], vec![]));

        // A refusal that comes with a network that came: the page built again shows it.
        page.service.failed();
        page.service.state.replace(Some(state(
            vec![home(), network("Lab", Security::Open)],
            vec![],
        )));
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

        // A network goes while the note is on screen: the page built again keeps it.
        page.service
            .state
            .replace(Some(state(vec![home()], vec![])));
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
        page.service.state.replace(Some(state(
            vec![home(), network("Lab", Security::Open)],
            vec![],
        )));
        page.service.changed();
        assert_eq!(page.turn(&mut next), Turn::Rebuild);
        let mut fourth = Ui::new("t", Theme::default(), false);
        page.build(&mut fourth, Ui::ROOT, &mut Look::plain());
        assert!(note(&page, &fourth));
        assert_eq!(fourth.announcement(), None);

        // A refusal with a rebuild the popover closed before: nothing shown, nothing said.
        page.service.failed();
        page.service
            .state
            .replace(Some(state(vec![home()], vec![])));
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
        let (mut page, _received, _ui) = page(state(vec![], vec![]));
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
        let home = || network("Home Network", Security::Open);
        let (mut page, _received, mut ui) = page(state(vec![home()], vec![]));
        let fresh = |page: &mut Page| {
            let mut ui = Ui::new("t", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &mut Look::plain());
            ui
        };

        // A note shown in place, then the page closes: the page built again has none.
        page.service.failed();
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(note(&page, &ui));
        page.closed(&mut ui);
        let mut next = fresh(&mut page);
        assert!(!note(&page, &next));

        // A refusal with a rebuild, then the page closes before it is built again.
        page.service.failed();
        page.service.state.replace(Some(state(
            vec![home(), network("Lab", Security::Open)],
            vec![],
        )));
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
            .replace(Some(state(vec![home()], vec![])));
        page.service.changed();
        assert_eq!(page.turn(&mut later), Turn::Rebuild);
        let last = fresh(&mut page);
        assert!(!note(&page, &last));
        assert_eq!(last.announcement(), None);
    }

    #[test]
    fn the_switches_and_the_vpn_check_boxes_send_their_commands() {
        let (mut page, mut received, mut ui) = page(state(
            vec![],
            vec![
                vpn("Office VPN", None),
                vpn("Home VPN", Some("/active/home")),
            ],
        ));
        let (wifi, airplane, off, on) = {
            let ids = ids(&page);
            let airplane = ids.airplane;
            (ids.wifi, airplane, ids.vpn_rows[0].0, ids.vpn_rows[1].0)
        };
        click(&mut page, &mut ui, wifi);
        assert!(matches!(
            received.try_recv(),
            Ok(NetworkCommand::Wireless(false))
        ));
        // athanor-osd's to carry out, never this page's own model's; with no runtime to ask it
        // on, the press is a failure the page shows.
        click(
            &mut page,
            &mut ui,
            airplane.expect("the page has the switch"),
        );
        assert!(received.try_recv().is_err());
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(ui.is_visible(ids(&page).failure.note));
        click(&mut page, &mut ui, off);
        assert!(matches!(
            received.try_recv(),
            Ok(NetworkCommand::Activate { connection, device, specific })
                if connection == "/vpn/Office VPN" && device == "/" && specific == "/"
        ));
        click(&mut page, &mut ui, on);
        assert!(matches!(
            received.try_recv(),
            Ok(NetworkCommand::Deactivate(active)) if active == "/active/home"
        ));
    }

    /// What athanor-osd answers: nothing to say when the radios answered; the note, and the
    /// switch back at the state, when one refused or no answer came.
    #[test]
    fn airplane_mode_that_a_radio_refused_shows_the_failure_note() {
        for (answer, noted) in [
            (Some(Ok(())), false),
            (Some(Err("Bluetooth stayed on".to_owned())), true),
            (None, true),
        ] {
            let (mut page, _received, mut ui) = page(state(vec![], vec![]));
            let airplane = ids(&page).airplane.expect("the page has the switch");
            ui.set_active(airplane, true);
            let context = glib::MainContext::new();
            let heard = context.with_thread_default(|| {
                let (tx, rx) = oneshot::channel();
                page.service.heard(Some(rx));
                match &answer {
                    Some(answer) => tx.send(answer.clone()).expect("the page listens"),
                    None => drop(tx),
                }
                while context.iteration(false) {}
            });
            heard.expect("the context is this thread's");
            page.turn(&mut ui);
            assert_eq!(
                ui.is_visible(ids(&page).failure.note),
                noted,
                "{answer:?}: the note"
            );
            assert_eq!(ui.is_active(airplane), !noted, "{answer:?}: the switch");
        }
    }

    /// There is no state to go back to then: the switch shows no airplane mode.
    #[test]
    fn airplane_mode_refused_without_network_manager_puts_the_switch_back() {
        let (mut page, _received, _) = page(state(vec![], vec![]));
        page.service.state.replace(None);
        page.service.changed();
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        let airplane = ids(&page).airplane.expect("the page has the switch");
        ui.set_active(airplane, true);
        page.service.heard(None);
        page.turn(&mut ui);
        assert!(ui.is_visible(ids(&page).failure.note));
        assert!(!ui.is_active(airplane));
    }

    /// A network whose strength, link or saved connection changes keeps its row, which keeps
    /// the keyboard focus on the row the person just pressed; a network that comes or goes
    /// builds the rows again (#1248).
    #[test]
    fn a_network_that_connects_keeps_its_row_and_a_new_network_rebuilds_them() {
        let both = |cafe: Network, lab: Network| state(vec![cafe, lab], vec![]);
        let (mut page, mut received, _) = page(both(
            network("Cafe", Security::Open),
            network("Lab", Security::Open),
        ));
        // The weak icon alone has an image: the row's image tells which icon it shows.
        let weak = "network-wireless-signal-weak-symbolic";
        let mut look = Look {
            icon: Box::new(move |name| {
                (name == weak)
                    .then(|| Image::from_rgba8(1, 1, vec![0; 4]).ok())
                    .flatten()
            }),
            ..Look::plain()
        };
        let mut ui = Ui::new("t", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, &mut look);
        assert_eq!(page.turn(&mut ui), Turn::Unchanged);
        let (cafe, lab) = (ids(&page).rows[0].0, ids(&page).rows[1].0);
        let image = |ui: &Ui| {
            matches!(
                &ui.widget(cafe).kind,
                Kind::LabelledButton { image: Some(_), .. }
            )
        };
        assert!(!image(&ui));

        let mut stronger = network("Cafe", Security::Open);
        stronger.strength = 60;
        page.service
            .state
            .replace(Some(both(stronger, network("Lab", Security::Open))));
        page.service.changed();
        assert_eq!(page.turn(&mut ui), Turn::Updated, "the same icon");
        let mut connected = network("Cafe", Security::Open);
        connected.strength = 20;
        connected.link = Link::Connected;
        connected.active = Some("/active/cafe".to_owned());
        page.service.state.replace(Some(both(
            connected.clone(),
            network("Lab", Security::Open),
        )));
        page.service.changed();
        assert_eq!(
            page.turn(&mut ui),
            Turn::Updated,
            "only the rows' state changed"
        );
        assert_eq!((ids(&page).rows[0].0, ids(&page).rows[1].0), (cafe, lab));
        assert!(image(&ui), "the weak icon, set in place");
        let name = tr_with("{network}, connected", "network", "Cafe");
        assert!(matches!(
            &ui.widget(cafe).kind,
            Kind::LabelledButton { label, text, .. } if *label == name && *text == name
        ));
        // The row's press acts on the state the update brought.
        click(&mut page, &mut ui, cafe);
        assert!(matches!(
            received.try_recv(),
            Ok(NetworkCommand::Deactivate(active)) if active == "/active/cafe"
        ));

        let lab = network("Lab", Security::Open);
        for (now, why) in [
            (
                vec![lab.clone(), connected, network("New", Security::Open)],
                "a network came",
            ),
            (vec![lab], "a network left"),
        ] {
            page.service.state.replace(Some(state(now, vec![])));
            page.service.changed();
            assert_eq!(page.turn(&mut ui), Turn::Rebuild, "{why}");
            ui = Ui::new("t", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &mut Look::plain());
        }
        page.service.failed();
        page.service.changed();
        let mut fresh = Ui::new("t", Theme::default(), false);
        page.build(&mut fresh, Ui::ROOT, &mut Look::plain());
        assert_eq!(page.turn(&mut fresh), Turn::Unchanged);
    }

    #[test]
    fn a_vpn_that_connects_keeps_its_row_and_a_new_vpn_rebuilds_them() {
        let (mut page, mut received, mut ui) = page(state(vec![], vec![vpn("Office VPN", None)]));
        let row = ids(&page).vpn_rows[0].0;
        click(&mut page, &mut ui, row);
        assert!(matches!(
            received.try_recv(),
            Ok(NetworkCommand::Activate { .. })
        ));
        page.service.state.replace(Some(state(
            vec![],
            vec![vpn("Office VPN", Some("/active/office"))],
        )));
        page.service.changed();
        assert_eq!(
            page.turn(&mut ui),
            Turn::Updated,
            "only the VPN's link changed"
        );
        assert!(ui.is_active(row));
        // The switch turns off the active connection the update brought.
        click(&mut page, &mut ui, row);
        assert!(matches!(
            received.try_recv(),
            Ok(NetworkCommand::Deactivate(active)) if active == "/active/office"
        ));
        page.service
            .state
            .replace(Some(state(vec![], vec![vpn("Office VPN", None)])));
        page.service.changed();
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(!ui.is_active(row));
        page.service.state.replace(Some(state(
            vec![],
            vec![vpn("Home VPN", None), vpn("Office VPN", None)],
        )));
        page.service.changed();
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
    }

    /// A network's row, and `later` the same one with another above it and another text.
    fn network_row(later: bool) -> (Ui, WidgetId) {
        let mut lab = network("Lab", Security::Open);
        let mut networks = Vec::new();
        if later {
            lab.link = Link::Connecting;
            networks.push(network("Cafe", Security::Open));
        }
        networks.push(lab);
        let (page, _received, ui) = page(state(networks, vec![]));
        let mut rows = ids(&page).rows.iter();
        let row = rows.find(|(_, n)| n.label == "Lab").expect("its row").0;
        (ui, row)
    }

    /// The row of the second of two VPNs of one name, and `later` with a third above them.
    fn vpn_row(later: bool) -> (Ui, WidgetId) {
        let office = |at: &str| Vpn {
            connection: at.to_owned(),
            ..vpn("Office VPN", None)
        };
        let mut vpns = vec![office("/vpn/1"), office("/vpn/2")];
        if later {
            vpns.insert(0, office("/vpn/0"));
        }
        let (page, _received, ui) = page(state(vec![], vpns));
        let mut rows = ids(&page).vpn_rows.iter();
        let row = rows.find(|(_, v)| v.connection == "/vpn/2");
        (ui, row.expect("its row").0)
    }

    /// A row is its network's or its VPN's, even with two of one name: the focus, a held Space
    /// and a press stay on it when another comes above and its own text changes.
    #[test]
    fn a_network_and_a_vpn_keep_what_the_person_began_on_their_rows() {
        crate::sal::keeps_a_row(network_row);
        crate::sal::keeps_a_row(vpn_row);
    }

    /// The same in the bar's popover, which is drawn again as a popover opened anew.
    #[test]
    fn a_popover_keeps_what_the_person_began_on_a_network_and_a_vpn() {
        road::on_shell(
            "sal::network::tests::a_popover_keeps_what_the_person_began_on_a_network_and_a_vpn",
            |shell| {
                road::keeps_a_row(shell, network_row);
                road::keeps_a_row(shell, vpn_row);
            },
        );
    }

    /// The model lists the networks by their link and strength. While the page is on screen
    /// its rows stay where they are all the same, and a new one comes after them; the next
    /// opening has the model's order. Each row shows and acts on its own network or VPN.
    #[test]
    fn the_rows_stay_in_place_until_the_next_opening() {
        let order = |page: &Page| {
            let ids = ids(page);
            let networks = ids.rows.iter().map(|(_, n)| n.label.clone());
            let vpns = ids.vpn_rows.iter().map(|(_, v)| v.label.clone());
            networks.chain(vpns).collect::<Vec<_>>()
        };
        let publish = |page: &Page, networks: Vec<Network>, vpns: Vec<Vpn>| {
            page.service.state.replace(Some(state(networks, vpns)));
            page.service.changed();
        };
        let build = |page: &mut Page| {
            let mut ui = Ui::new("t", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, &mut Look::plain());
            ui
        };
        let (cafe, lab) = (
            network("Cafe", Security::Open),
            network("Lab", Security::Open),
        );
        let (mut page, mut received, mut ui) = page(state(
            vec![cafe.clone(), lab.clone()],
            vec![vpn("Home", None), vpn("Office", None)],
        ));
        let (cafe_row, office_row) = (ids(&page).rows[0].0, ids(&page).vpn_rows[1].0);
        let mut up = lab;
        up.link = Link::Connected;
        up.active = Some("/active/lab".to_owned());
        let office = vpn("Office", Some("/active/office"));
        let vpns = vec![office, vpn("Home", None)];
        publish(&page, vec![up.clone(), cafe.clone()], vpns.clone());
        assert_eq!(page.turn(&mut ui), Turn::Updated, "another order");
        assert_eq!(order(&page), ["Cafe", "Lab", "Home", "Office"]);
        assert!(ui.is_active(office_row));
        click(&mut page, &mut ui, office_row);
        assert!(matches!(
            received.try_recv(),
            Ok(NetworkCommand::Deactivate(active)) if active == "/active/office"
        ));
        click(&mut page, &mut ui, cafe_row);
        assert!(matches!(
            received.try_recv(),
            Ok(NetworkCommand::Join { network }) if network.label == "Cafe"
        ));

        let mut vpns = vpns;
        vpns.insert(0, vpn("Travel", None));
        let new = network("New", Security::Open);
        publish(&page, vec![up, new, cafe], vpns);
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
        build(&mut page);
        assert_eq!(
            order(&page),
            ["Cafe", "Lab", "New", "Home", "Office", "Travel"]
        );

        page.dropped();
        build(&mut page);
        assert_eq!(
            order(&page),
            ["Lab", "New", "Cafe", "Travel", "Office", "Home"]
        );
    }

    #[test]
    fn a_vpn_with_another_name_rebuilds_the_rows() {
        let office = vpn("Office VPN", None);
        let home = vpn("Home VPN", None);
        let (mut page, _received, mut ui) = page(state(vec![], vec![home.clone(), office.clone()]));
        let renamed = Vpn {
            label: "Office".to_owned(),
            ..office
        };
        page.service
            .state
            .replace(Some(state(vec![], vec![home, renamed])));
        page.service.changed();
        assert_eq!(page.turn(&mut ui), Turn::Rebuild, "a VPN renamed in place");
    }
}
