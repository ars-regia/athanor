//! The seat's layout group through athanor-sulphur's `athanor_keyboard_group_manager_v1`
//! (doc_lock_and_prompts.md, LP14): the chip switches it, and the lock restores at unlock the
//! group active when it asked for the lock. The manager is bound on Sal's own connection
//! (`Shell::bind_global`), which Sulphur admits by the lock's line of its allow-list; a second
//! connection would be granted nothing (D42). Its object is made from the seat's keyboard as
//! Sal holds it (`Shell::wl_keyboard`), so the lock has no keyboard object of its own, which
//! would be sent every key of the password (LP1).
//!
//! Its queue is drained only by `dispatch_pending`, after each read of the driver's loop: never
//! by a call that reads the connection itself, behind the driver (`Shell::event_queue`).

use athanor_sal::Shell;
use wayland_client::globals::BindError;
use wayland_client::protocol::wl_keyboard::WlKeyboard;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

/// The protocol's client side, generated from athanor-sulphur-client's description; private,
/// so that nothing generated is part of the crate's interface.
#[allow(
    dead_code,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    unused_imports,
    unused_variables,
    clippy::all
)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        // The generated tables name `wayland_backend`, which wayland-client re-exports.
        use wayland_client::backend as wayland_backend;
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!(
            "../../../../system/athanor-sulphur-client/protocols/athanor-keyboard-group-v1.xml"
        );
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!(
        "../../../../system/athanor-sulphur-client/protocols/athanor-keyboard-group-v1.xml"
    );
}

use protocol::athanor_keyboard_group_manager_v1::AthanorKeyboardGroupManagerV1 as Manager;
use protocol::athanor_keyboard_group_v1::{self, AthanorKeyboardGroupV1 as Object};

/// What the compositor said of the group since it was last read.
#[derive(Debug, Default)]
pub struct Seen {
    /// The active group, at each `group` event.
    pub group: Option<u32>,
    /// The number of the seat's layouts, at each `layouts` event.
    pub layouts: Option<u32>,
}

/// The manager, bound once, and the group object of the seat's keyboard.
pub struct Group {
    queue: EventQueue<Seen>,
    manager: Manager,
    /// The keyboard the object was made from, and the object.
    object: Option<(WlKeyboard, Object)>,
}

impl Group {
    /// The manager, bound at version 2, which names the layouts, on a queue of Sal's own
    /// connection (`Shell::event_queue`, `Shell::bind_global`).
    pub fn bind(shell: &Shell) -> Result<Group, BindError> {
        let queue = shell.event_queue();
        let manager: Manager = shell.bind_global(&queue.handle(), 2..=2, ())?;
        Ok(Group {
            queue,
            manager,
            object: None,
        })
    }

    /// Follows the seat's keyboard, `keyboard` as Sal holds it now: the object is made once for
    /// each keyboard, since a second object of the same keyboard is a protocol error, and is
    /// destroyed with a keyboard the seat replaced. Then reads what the compositor sent: what
    /// changed, or `None`.
    pub fn follow(&mut self, keyboard: Option<WlKeyboard>) -> Option<Seen> {
        let current = self.object.as_ref().map(|(made, _)| made);
        if current != keyboard.as_ref() {
            if let Some((_, object)) = self.object.take() {
                object.destroy();
            }
            self.object = keyboard.map(|keyboard| {
                let object = self
                    .manager
                    .get_keyboard_group(&keyboard, &self.queue.handle(), ());
                (keyboard, object)
            });
        }
        let mut seen = Seen::default();
        if let Err(error) = self.queue.dispatch_pending(&mut seen) {
            eprintln!("<4>athanor-lock: the keyboard group's events: {error}");
        }
        (seen.group.is_some() || seen.layouts.is_some()).then_some(seen)
    }

    /// Asks for `group`. A group past the seat's, or a request Sulphur does not grant, is
    /// ignored by the compositor; nothing is sent without a keyboard.
    pub fn set(&self, group: u32) {
        if let Some((_, object)) = &self.object {
            object.set_group(group);
        }
    }
}

impl Dispatch<Object, ()> for Seen {
    fn event(
        seen: &mut Self,
        _: &Object,
        event: athanor_keyboard_group_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            athanor_keyboard_group_v1::Event::Group { group } => seen.group = Some(group),
            athanor_keyboard_group_v1::Event::Layouts { names } => {
                // One line per group, each ended by a newline; the names are never kept.
                seen.layouts = u32::try_from(names.matches('\n').count()).ok();
            }
        }
    }
}

impl Dispatch<Manager, ()> for Seen {
    fn event(
        _: &mut Self,
        _: &Manager,
        _: <Manager as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
