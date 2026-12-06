//! The touchpad key's switch under athanor-sulphur, which tells its state to the on-screen
//! display alone (doc_osd.md K2, doc_own_stack.md OS5): `athanor_touchpad_switch_v1`. This crate
//! binds it at the first watch (`Client::watch_touchpad`), so a client that never watches the
//! switch never binds it. Every name of it in this crate is in this file.

use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

use crate::connection::{bind, Client, Error, State};
use crate::model::Event;
use crate::protocols::touchpad::client::athanor_touchpad_switch_v1::{
    self, AthanorTouchpadSwitchV1,
};

/// athanor-sulphur's switch, bound at the first watch, and its last state.
#[derive(Default)]
pub(crate) struct Globals {
    switch: Option<AthanorTouchpadSwitchV1>,
    /// `Some(true)` while the touchpads are on; `None` before the first state.
    on: Option<bool>,
}

impl Client {
    /// Follows the touchpad key's switch (`Event::Touchpad`) through athanor-sulphur's global,
    /// bound here once, and returns who owns the switch: `Some(true)`, the compositor, which
    /// offers the global; `Some(false)`, cosmic-comp, known by its keyboard-layout manager,
    /// whose switch is the override a client writes; `None`, unknown, where neither is offered,
    /// as under athanor-sulphur for a client it does not grant the global.
    pub fn watch_touchpad(&self) -> Result<Option<bool>, Error> {
        self.live()?;
        {
            let mut state = self.inner.state.borrow_mut();
            let cosmic = state.globals.keyboard_layouts.is_some();
            let globals = &mut state.globals.touchpad;
            if globals.switch.is_some() {
                return Ok(Some(true));
            }
            globals.switch = bind(&self.inner.registry, &self.inner.qh, 1..=1);
            if globals.switch.is_none() {
                return Ok(cosmic.then_some(false));
            }
        }
        self.flush().map(|()| Some(true))
    }

    /// Whether the touchpads are on, as the compositor's switch last said; `None` before its
    /// first state, or without the switch.
    pub fn touchpad(&self) -> Option<bool> {
        self.inner.state.borrow().globals.touchpad.on
    }
}

impl Dispatch<AthanorTouchpadSwitchV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &AthanorTouchpadSwitchV1,
        event: athanor_touchpad_switch_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let athanor_touchpad_switch_v1::Event::State { state: wire } = event;
        let on = match wire {
            WEnum::Value(athanor_touchpad_switch_v1::State::On) => true,
            WEnum::Value(athanor_touchpad_switch_v1::State::Off) => false,
            WEnum::Unknown(value) => {
                tracing::warn!(value, "an unknown state of the touchpad switch; ignored");
                return;
            }
        };
        state.set_touchpad(on);
    }
}

impl State {
    /// The switch's state, as an event when it changed; the first state, sent at bind, is
    /// kept without one, since nobody pressed the key for it.
    fn set_touchpad(&mut self, on: bool) {
        let before = self.globals.touchpad.on.replace(on);
        if before.is_some_and(|before| before != on) {
            self.events.push(Event::Touchpad(on));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only an offered switch says the compositor owns it, and only cosmic-comp's manager says
    /// the override is the switch: a client athanor-sulphur does not grant the global learns
    /// nothing, so it never writes cosmic-comp's override there.
    #[test]
    fn who_owns_the_switch_is_unknown_without_the_global_or_cosmic_comp() {
        let _context = crate::MAIN_CONTEXT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_connection, client, _bound) = crate::windows::tests::connect(&[]);
        assert_eq!(client.watch_touchpad().expect("watch"), None, "not granted");
        let (_connection, client, _bound) =
            crate::windows::tests::connect(&["zcosmic_keyboard_layout_manager_v1"]);
        assert_eq!(client.watch_touchpad().expect("watch"), Some(false));
        let (_connection, client, _bound) =
            crate::windows::tests::connect(&["athanor_touchpad_switch_v1"]);
        assert_eq!(client.watch_touchpad().expect("watch"), Some(true));
        assert_eq!(client.watch_touchpad().expect("again"), Some(true));
    }

    #[test]
    fn the_first_state_is_kept_and_each_change_is_an_event() {
        let mut state = State::default();
        state.set_touchpad(true);
        assert!(state.events.is_empty(), "the state sent at bind");
        state.set_touchpad(true);
        assert!(state.events.is_empty(), "no change");
        state.set_touchpad(false);
        state.set_touchpad(true);
        assert_eq!(
            state.events,
            [Event::Touchpad(false), Event::Touchpad(true)]
        );
        assert_eq!(state.globals.touchpad.on, Some(true));
    }
}
