//! One dock per session: the toolkit dock owns the dock's name on the session bus, as the GTK
//! dock's `GApplication` does, and a second copy that finds it owned exits instead of drawing a
//! second dock beside the first.

use gio::glib;
use gio::glib::prelude::{StaticVariantType, ToVariant};
use gio::{BusType, DBusCallFlags, DBusConnection};

/// `DBUS_NAME_FLAG_DO_NOT_QUEUE`: a name already owned is refused, not waited for.
const DO_NOT_QUEUE: u32 = 4;

/// What asking for the name gave.
pub enum Claim {
    /// This dock owns the name, for as long as the connection lives.
    First(DBusConnection),
    /// Another dock owns it.
    Taken,
}

/// Asks the session bus for `name`.
pub fn claim(name: &str) -> Result<Claim, glib::Error> {
    let bus = gio::bus_get_sync(BusType::Session, gio::Cancellable::NONE)?;
    let reply = bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&(name, DO_NOT_QUEUE).to_variant()),
        Some(&<(u32,)>::static_variant_type()),
        DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    )?;
    let Some((code,)) = reply.get::<(u32,)>() else {
        return Err(glib::Error::new(
            gio::IOErrorEnum::InvalidData,
            "RequestName answered no (u)",
        ));
    };
    Ok(if first(code) {
        Claim::First(bus)
    } else {
        Claim::Taken
    })
}

/// Whether `RequestName`'s answer makes this process the name's owner: primary owner (1) or
/// already the owner (4); in the queue (2) cannot happen without queueing, and exists (3) is
/// another owner.
fn first(code: u32) -> bool {
    matches!(code, 1 | 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_owning_the_name_runs_a_dock() {
        assert!(first(1), "primary owner");
        assert!(first(4), "already the owner");
        assert!(!first(2), "queued");
        assert!(!first(3), "another dock owns it");
        assert!(!first(0));
    }
}
