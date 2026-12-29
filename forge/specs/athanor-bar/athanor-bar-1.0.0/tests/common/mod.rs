//! The services of the lock notice's tests, on the private buses of each.

use std::cell::RefCell;
use std::rc::Rc;

use gio::prelude::*;

const NOTIFICATIONS: &str = r#"<node><interface name="org.freedesktop.Notifications">
  <method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/>
  <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
  <arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>
  <arg type="u" direction="out"/></method></interface></node>"#;

/// Serves `interface` of `xml` at `path` under `name`: each call is kept and gets `answer`.
pub fn serve(
    address: &str,
    name: &str,
    path: &str,
    xml: &str,
    answer: Option<glib::Variant>,
) -> (gio::DBusConnection, Rc<RefCell<Vec<glib::Variant>>>) {
    let connection = gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .expect("a connection to the bus");
    let node = gio::DBusNodeInfo::for_xml(xml).expect("the interface's description");
    let calls = Rc::new(RefCell::new(Vec::new()));
    let kept = calls.clone();
    connection
        .register_object(path, &node.interfaces()[0])
        .method_call(move |_, _, _, _, _, args, invocation| {
            kept.borrow_mut().push(args);
            invocation.return_value(answer.as_ref());
        })
        .build()
        .expect("the object");
    connection
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(name, 0u32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        )
        .expect("the name");
    (connection, calls)
}

/// The notification service: the arguments of each `Notify`.
pub fn notices_on(address: &str) -> (gio::DBusConnection, Rc<RefCell<Vec<glib::Variant>>>) {
    serve(
        address,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        NOTIFICATIONS,
        Some((1u32,).to_variant()),
    )
}
