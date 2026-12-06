//! athanor-touchpad-v1 (doc_own_stack.md OS5, doc_osd.md K2): the state of the session's
//! touchpad switch, which the touchpad key flips (D16), told to the on-screen display. The
//! description is Athanor's own, `system/athanor-sulphur-client/protocols/athanor-touchpad-v1.xml`.
//! The global is privileged (OS4): `athanor-osd` is its one client. It has no request that
//! changes the switch.

use crate::identity::Privilege;
use crate::state::{granted, State};
use protocol::athanor_touchpad_switch_v1::{self, AthanorTouchpadSwitchV1};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New};
use smithay::wayland::{Dispatch2, GlobalDispatch2};

/// The server side of the description, laid out as `wayland-protocols` lays out its own.
#[allow(
    dead_code,
    missing_docs,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    unused_imports,
    unused_variables,
    clippy::all
)]
pub mod protocol {
    use smithay::reexports::wayland_server;
    use smithay::reexports::wayland_server::protocol::*;

    pub mod __interfaces {
        // The generated tables name `wayland_backend`, which wayland-server re-exports.
        use smithay::reexports::wayland_server::backend as wayland_backend;
        use smithay::reexports::wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!(
            "../../../../system/athanor-sulphur-client/protocols/athanor-touchpad-v1.xml"
        );
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!(
        "../../../../system/athanor-sulphur-client/protocols/athanor-touchpad-v1.xml"
    );
}

/// The user data of the global and of every switch object.
pub struct TouchpadSwitch;

/// Offers the global to the clients the allow-list grants it.
pub fn global(dh: &DisplayHandle) {
    dh.create_global::<State, AthanorTouchpadSwitchV1, _>(1, TouchpadSwitch);
}

/// The protocol's value of the switch.
fn wire(off: bool) -> athanor_touchpad_switch_v1::State {
    if off {
        athanor_touchpad_switch_v1::State::Off
    } else {
        athanor_touchpad_switch_v1::State::On
    }
}

impl GlobalDispatch2<AthanorTouchpadSwitchV1, State> for TouchpadSwitch {
    fn bind(
        &self,
        state: &mut State,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<AthanorTouchpadSwitchV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let object = data_init.init(resource, TouchpadSwitch);
        object.state(wire(state.touchpads_off));
        state.touchpad_switches.push(object);
    }

    fn can_view(&self, client: &Client) -> bool {
        granted(client, Privilege::TouchpadSwitch)
    }
}

impl Dispatch2<AthanorTouchpadSwitchV1, State> for TouchpadSwitch {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _object: &AthanorTouchpadSwitchV1,
        request: athanor_touchpad_switch_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            athanor_touchpad_switch_v1::Request::Destroy => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, object: &AthanorTouchpadSwitchV1) {
        state.touchpad_switches.retain(|kept| kept != object);
    }
}

impl State {
    /// Sends the switch's state to every switch object, at each change of it.
    pub(crate) fn send_touchpad_switch(&self) {
        let off = wire(self.touchpads_off);
        for object in &self.touchpad_switches {
            object.state(off);
        }
    }
}
