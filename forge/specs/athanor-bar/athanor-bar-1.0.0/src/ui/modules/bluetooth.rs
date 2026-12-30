//! The bar's Bluetooth (doc_bar.md, BR3), as the GTK bar's `ui/bluetooth.rs` was: a button with
//! the model's icon, hidden until BlueZ's first state, and athanor-controls' Bluetooth page in
//! its popover, with the devices nearby while it is open and the pairing prompts
//! athanor-sessiond asks of the bar, which open the popover by themselves, from the centre of the
//! bar when the button is not drawn. athanor-sessiond owns the session's one pairing agent
//! (doc_session_daemons.md SD24): the bar registers none and never writes `Pairable`.

use std::cell::RefCell;
use std::rc::Rc;

use athanor_bar::i18n::tr;
use athanor_controls::bridge;
use athanor_controls::sal::bluetooth::Page;
use athanor_sal::{Event, Ui, WidgetId};
use athanor_services::bluetooth::{self, BluetoothState};

use super::{controls, Cx, Module, Reply, Start, ICON};

struct Bluetooth {
    page: Page,
    /// The model's last state; `None` while BlueZ is away, and the button is hidden.
    state: Rc<RefCell<Option<BluetoothState>>>,
    /// The button's icon, as last drawn.
    drawn: Option<&'static str>,
}

pub fn new(_start: &Start) -> Option<Box<dyn Module>> {
    let Some(services) = bridge::services() else {
        tracing::warn!("no runtime for the models; the Bluetooth module is hidden");
        return None;
    };
    let state = Rc::new(RefCell::new(None));
    let followed = state.clone();
    bridge::follow(
        services.bluetooth.0.clone(),
        move |now: &Option<BluetoothState>| {
            followed.replace(now.clone());
        },
    );
    Some(Box::new(Bluetooth {
        page: Page::with_pairing(&services),
        state,
        drawn: None,
    }))
}

impl Bluetooth {
    /// The button's icon now; `None` while the module is hidden.
    fn icon(&self) -> Option<&'static str> {
        self.state.borrow().as_ref().map(bluetooth::module_icon)
    }

    /// Closes the popover once the person confirmed a pairing.
    fn reply(&mut self) -> Reply {
        if self.page.wants_close() {
            Reply::Close
        } else {
            Reply::Stay
        }
    }
}

impl Module for Bluetooth {
    fn button(&mut self, cx: &mut Cx, ui: &mut Ui, group: WidgetId) -> Option<WidgetId> {
        self.drawn = self.icon();
        let icon = self.drawn?;
        Some(
            cx.icons
                .button(ui, group, icon, ICON, cx.scale, &tr("Bluetooth"), None),
        )
    }

    fn stale(&self, _cx: &Cx) -> bool {
        self.icon() != self.drawn
    }

    fn open(&mut self, cx: &mut Cx) -> Option<Ui> {
        let (mut ui, under, mut look) =
            controls::popover(&tr("Bluetooth"), controls::rows(cx.theme), cx);
        self.page.build(&mut ui, under, &mut look);
        Some(ui)
    }

    fn event(&mut self, _cx: &mut Cx, ui: &mut Ui, event: Event) -> Reply {
        self.page.event(ui, &event);
        self.reply()
    }

    fn refresh(&mut self, _cx: &mut Cx, ui: &mut Ui) -> Reply {
        let size = ui.size();
        let turn = self.page.turn(ui);
        controls::after_turn(turn, || ui.layout() != size, || self.reply())
    }

    fn wants_open(&mut self) -> bool {
        self.page.wants_open()
    }

    fn changed(&self) -> bool {
        self.page.changed()
    }

    fn closed(&mut self) {
        // The popover's widgets went with it: a confirmation it showed is declined, and
        // discovery stops.
        self.page.dropped();
    }
}

#[cfg(test)]
mod tests {
    use athanor_services::Services;

    use super::*;

    #[test]
    fn the_note_of_a_failure_moves_no_control() {
        let models = Services::detached();
        models.bluetooth.send_replace(Some(BluetoothState {
            adapter: "/hci0".to_owned(),
            powered: true,
            discovering: false,
            pairable: false,
            discoverable: false,
            paired: Vec::new(),
            nearby: Vec::new(),
            refused: 0,
        }));
        controls::tests::a_note_moves_no_control(|| Bluetooth {
            page: Page::new(&models.services),
            state: Rc::default(),
            drawn: None,
        });
    }
}
