//! The power menu's Lock tells the person when logind does not take the request
//! (doc_bar.md BR3): real calls on private buses, the notice read as the notification
//! service gets it. A process of its own: GIO reads the buses' addresses once.

use std::cell::RefCell;
use std::rc::Rc;

use athanor_bar::{logind, power::Action};
use gio::prelude::*;

const NOTIFICATIONS: &str = r#"<node><interface name="org.freedesktop.Notifications">
  <method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/>
  <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
  <arg type="as" direction="in"/><arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>
  <arg type="u" direction="out"/></method></interface></node>"#;
const LOGIN_SESSION: &str = r#"<node><interface name="org.freedesktop.login1.Session">
  <method name="Lock"/></interface></node>"#;

/// Serves `interface` of `xml` at `path` under `name`: each call is kept and gets `answer`.
fn serve(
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

#[test]
fn a_lock_that_logind_does_not_take_is_told_and_no_other_action_is() {
    let buses = [(); 2].map(|()| gio::TestDBus::new(gio::TestDBusFlags::NONE));
    let [system, session] = buses.each_ref().map(|bus| {
        bus.up();
        bus.bus_address().expect("a bus")
    });
    std::env::set_var("DBUS_SYSTEM_BUS_ADDRESS", &system);
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &session);
    let (_server, notices) = serve(
        &session,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        NOTIFICATIONS,
        Some((1u32,).to_variant()),
    );
    let context = glib::MainContext::default();

    // No logind is on the bus: both calls fail.
    context.block_on(logind::run_or_tell(Action::Suspend));
    assert!(notices.borrow().is_empty(), "a suspend that fails is seen");
    context.block_on(logind::run_or_tell(Action::Lock));
    let told = notices.borrow().clone();
    assert_eq!(told.len(), 1, "one notice: {told:?}");
    assert_eq!(
        told[0].child_value(3).str(),
        Some("The screen did not lock")
    );
    let hints = glib::VariantDict::new(Some(&told[0].child_value(6)));
    assert_eq!(
        hints.lookup::<u8>("urgency"),
        Ok(Some(2)),
        "critical, which do not disturb does not hide"
    );

    let (_login, locks) = serve(
        &system,
        "org.freedesktop.login1",
        "/org/freedesktop/login1/session/auto",
        LOGIN_SESSION,
        None,
    );
    context.block_on(logind::run_or_tell(Action::Lock));
    assert_eq!(locks.borrow().len(), 1, "logind takes the request");
    assert_eq!(notices.borrow().len(), 1, "nothing is said of it");
    // `down` would wait for the process's own connections, which last as long as it does.
    buses.iter().for_each(gio::TestDBus::stop);
}
