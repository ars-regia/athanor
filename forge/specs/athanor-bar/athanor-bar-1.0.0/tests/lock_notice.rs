//! The power menu's Lock tells the person when logind does not take the request
//! (doc_session_daemons.md SD4): real calls on private buses, the notice read as the notification
//! service gets it. A process of its own: GIO reads the buses' addresses once.

mod common;

use std::time::Duration;

use athanor_bar::{i18n::tr, logind, power::Action};
use common::{notices_on, serve};

const LOGIN_SESSION: &str = r#"<node><interface name="org.freedesktop.login1.Session">
  <method name="Lock"/></interface></node>"#;

#[test]
fn a_lock_that_logind_does_not_take_is_told_and_no_other_action_is() {
    let buses = [(); 2].map(|()| gio::TestDBus::new(gio::TestDBusFlags::NONE));
    let [system, session] = buses.each_ref().map(|bus| {
        bus.up();
        bus.bus_address().expect("a bus")
    });
    std::env::set_var("DBUS_SYSTEM_BUS_ADDRESS", &system);
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &session);
    let (_server, notices) = notices_on(&session);
    let context = glib::MainContext::default();

    // No logind is on the bus: both calls fail.
    context.block_on(logind::run_or_tell(Action::Suspend));
    assert!(notices.borrow().is_empty(), "a suspend that fails is seen");
    context.block_on(logind::run_or_tell(Action::Lock));
    let told = notices.borrow().clone();
    assert_eq!(told.len(), 1, "one notice: {told:?}");
    assert_eq!(
        told[0].child_value(3).str(),
        Some(tr("The screen did not lock").as_str())
    );
    let hints = glib::VariantDict::new(Some(&told[0].child_value(6)));
    assert_eq!(
        hints.lookup::<u8>("urgency"),
        Ok(Some(2)),
        "critical, which do not disturb does not hide"
    );

    context.block_on(logind::run_or_tell(Action::Lock));
    let replaced: Vec<_> = notices
        .borrow()
        .iter()
        .map(|notice| notice.child_value(1).get::<u32>())
        .collect();
    assert_eq!(replaced, [Some(0), Some(1)], "one notice stays, the last");

    // Pressed again while the notice of the first is being sent.
    let sent = notices.borrow().len();
    context.block_on(async {
        let first = glib::spawn_future_local(logind::run_or_tell(Action::Lock));
        while notices.borrow().len() == sent {
            glib::timeout_future(Duration::from_millis(5)).await;
        }
        logind::run_or_tell(Action::Lock).await;
        first.await.expect("the first request ends");
    });
    assert_eq!(notices.borrow().len(), 3, "one notice for the two");

    let (_login, locks) = serve(
        &system,
        "org.freedesktop.login1",
        "/org/freedesktop/login1/session/auto",
        LOGIN_SESSION,
        None,
    );
    context.block_on(logind::run_or_tell(Action::Lock));
    assert_eq!(locks.borrow().len(), 1, "logind takes the request");
    assert_eq!(notices.borrow().len(), 3, "nothing is said of it");
    // `down` would wait for the process's own connections, which last as long as it does.
    buses.iter().for_each(gio::TestDBus::stop);
}
