//! The bar's network (doc_bar.md, BR3), as the GTK bar's `ui/network.rs` was: a button with the
//! model's icon, hidden until NetworkManager's first state, and athanor-controls' network page
//! in its popover. The bar asks for no password and registers no secret agent: the session's
//! is athanor-polkit-agent's (doc_bar.md, BR3; doc_lock_and_prompts.md, LP12).

use std::cell::RefCell;
use std::rc::Rc;

use athanor_bar::i18n::tr;
use athanor_controls::bridge;
use athanor_controls::sal::network::Page;
use athanor_sal::{Event, Ui, WidgetId};
use athanor_services::network::{self, NetworkState};

use super::{controls, Cx, Module, Reply, Start, ICON};
use crate::ui::look;

struct Network {
    page: Page,
    /// The model's last state; `None` while NetworkManager is away, and the button is hidden.
    state: Rc<RefCell<Option<NetworkState>>>,
    /// The button's icon, as last drawn.
    drawn: Option<&'static str>,
}

pub fn new(_start: &Start) -> Option<Box<dyn Module>> {
    let Some(services) = bridge::services() else {
        tracing::warn!("no runtime for the models; the network module is hidden");
        return None;
    };
    let state = Rc::new(RefCell::new(None));
    let followed = state.clone();
    bridge::follow(
        services.network.0.clone(),
        move |now: &Option<NetworkState>| {
            followed.replace(now.clone());
        },
    );
    Some(Box::new(Network {
        page: Page::new(&services),
        state,
        drawn: None,
    }))
}

impl Network {
    /// The button's icon now; `None` while the module is hidden.
    fn icon(&self) -> Option<&'static str> {
        self.state.borrow().as_ref().map(network::icon)
    }
}

impl Module for Network {
    fn button(&mut self, cx: &mut Cx, ui: &mut Ui, group: WidgetId) -> Option<WidgetId> {
        self.drawn = self.icon();
        let icon = self.drawn?;
        Some(
            cx.icons
                .button(ui, group, icon, ICON, cx.scale, &tr("Network"), None),
        )
    }

    fn stale(&self, _cx: &Cx) -> bool {
        self.icon() != self.drawn
    }

    fn open(&mut self, cx: &mut Cx) -> Option<Ui> {
        let (mut ui, frame) =
            look::popover(&tr("Network"), controls::rows(cx.theme), cx.rtl, cx.top);
        let mut drawn_with = controls::look(cx.icons, cx.scale, cx.rtl, cx.secondary);
        self.page.build(&mut ui, frame, &mut drawn_with);
        Some(ui)
    }

    fn event(&mut self, _cx: &mut Cx, ui: &mut Ui, event: Event) -> Reply {
        self.page.event(ui, &event);
        Reply::Stay
    }

    fn refresh(&mut self, _cx: &mut Cx, ui: &mut Ui) -> Reply {
        let size = ui.size();
        let turn = self.page.turn(ui);
        controls::after_turn(turn, || ui.layout() != size, || Reply::Stay)
    }

    fn changed(&self) -> bool {
        self.page.changed()
    }

    fn closed(&mut self) {
        // The popover's widgets went with it.
        self.page.dropped();
    }
}
