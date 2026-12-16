//! A global the driver does not bind, bound for the application on the driver's connection
//! ([`super::Shell::bind_global`]): the one connection, and the one identity the compositor gave
//! it, serve a protocol the toolkit does not speak.

use smithay_client_toolkit::shell::WaylandSurface;
use std::ops::RangeInclusive;
use wayland_client::globals::{BindError, GlobalListContents};
use wayland_client::protocol::wl_keyboard::WlKeyboard;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Dispatch, EventQueue, Proxy, QueueHandle};

use super::Shell;

impl Shell {
    /// A queue of the application's own on the driver's connection, for a global bound through
    /// [`Shell::bind_global`] and the objects made from it, whose events go to the application's
    /// own `Dispatch` implementations on `D`. The driver reads and flushes the connection; the
    /// application calls [`EventQueue::dispatch_pending`] in [`super::Application::turn`], which
    /// follows each read, and never `roundtrip` nor `blocking_dispatch`, which would read the
    /// connection behind the driver's back.
    // ponytail: with the `gpu` feature wgpu may read the connection outside the loop, and an
    // event it reads for this queue waits for the next turn; no gpu client binds a global today.
    pub fn event_queue<D>(&self) -> EventQueue<D> {
        self.conn.new_event_queue()
    }

    /// Binds a global the driver does not, found by the name of `I`'s interface, at the highest
    /// version of `version` the compositor offers, on a `queue` of [`Shell::event_queue`]: a
    /// protocol of the application's own, on the driver's one connection, which a compositor
    /// that admits clients by their connection, as athanor-sulphur does, admits as it admits the
    /// driver. A global the compositor does not announce to this client is
    /// [`BindError::NotPresent`]; one below `version`, or a `version` past what `I`'s description
    /// knows, is [`BindError::UnsupportedVersion`]. Of a global announced more than once, the
    /// first.
    pub fn bind_global<I, D, U>(
        &self,
        queue: &QueueHandle<D>,
        version: RangeInclusive<u32>,
        data: U,
    ) -> Result<I, BindError>
    where
        I: Proxy + 'static,
        D: Dispatch<I, U> + 'static,
        U: Send + Sync + 'static,
    {
        bind(&self.registry, queue, version, data)
    }

    /// Whether the compositor announced the global named `interface` to this client, read from
    /// the registry without binding it: athanor-sulphur announces a privileged global only to a
    /// client its allow-list grants it.
    pub fn offers(&self, interface: &str) -> bool {
        offers(&self.registry, interface)
    }

    /// The `wl_surface` of the open layer surface `id`, for a request of a global bound through
    /// [`Shell::bind_global`] that names it; `None` once it is closed, and for a surface of any
    /// other role: a lock surface's, above all, never leaves the driver. The driver keeps its
    /// role, its buffers and its state: a request that changes them goes through the driver.
    pub fn layer_wl_surface(&self, id: super::SurfaceId) -> Option<WlSurface> {
        self.surfaces
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| match &s.shown {
                super::Shown::Layer(layer) => Some(layer.wl_surface().clone()),
                _ => None,
            })
    }

    /// The seat's `wl_keyboard`, for a request of a global bound through [`Shell::bind_global`]
    /// that names it, as `athanor_keyboard_group_manager_v1.get_keyboard_group` does; `None`
    /// while the seat has no keyboard. Its events stay the driver's: they are dispatched on the
    /// driver's queue, with the driver's data, and a clone receives none of them, so no key
    /// reaches the application through it. The driver releases it when the seat loses its
    /// keyboard, and then answers `None`; an object made from it is the application's to
    /// destroy.
    ///
    /// The caller must never release the keyboard, nor destroy it any other way: the driver
    /// would keep the dead object as the seat's keyboard, read no key from it, and never ask
    /// for another until the seat loses its keyboard and gains one again.
    pub fn wl_keyboard(&self) -> Option<WlKeyboard> {
        self.keyboard.clone()
    }
}

/// Whether `registry` announced a global of `interface`.
pub(super) fn offers(registry: &WlRegistry, interface: &str) -> bool {
    registry
        .data::<GlobalListContents>()
        .is_some_and(|globals| {
            globals.with_list(|list| list.iter().any(|global| global.interface == interface))
        })
}

/// Binds the global of interface `I` that `registry` announced, at the highest version of
/// `version` it offers, on `queue`. Refused, never a panic: a global not announced is
/// [`BindError::NotPresent`]; one announced below `version`, an empty or zero `version`, or one
/// that asks for more than `I`'s description knows, is [`BindError::UnsupportedVersion`].
pub(super) fn bind<I, D, U>(
    registry: &WlRegistry,
    queue: &QueueHandle<D>,
    version: RangeInclusive<u32>,
    data: U,
) -> Result<I, BindError>
where
    I: Proxy + 'static,
    D: Dispatch<I, U> + 'static,
    U: Send + Sync + 'static,
{
    let interface = I::interface();
    // wayland-client's GlobalList::bind panics on the last; an application gets an error.
    if version.is_empty() || *version.start() == 0 || *version.end() > interface.version {
        return Err(BindError::UnsupportedVersion);
    }
    let (name, offered) = registry
        .data::<GlobalListContents>()
        .and_then(|globals| {
            globals.with_list(|list| {
                list.iter()
                    .find(|global| global.interface == interface.name)
                    .map(|global| (global.name, global.version))
            })
        })
        .ok_or(BindError::NotPresent)?;
    if offered < *version.start() {
        return Err(BindError::UnsupportedVersion);
    }
    Ok(registry.bind(name, offered.min(*version.end()), queue, data))
}
