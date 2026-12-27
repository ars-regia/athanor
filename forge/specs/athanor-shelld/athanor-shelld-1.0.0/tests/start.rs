//! A start that fails partway leaves nothing behind on the bus (#1727).

mod common;

use std::time::Duration;

use athanor_shelld::server::{self, Config, NOTIFICATIONS_NAME, WATCHER_NAME};
use common::Bus;
use zbus::fdo::{DBusProxy, RequestNameFlags};
use zbus::names::BusName;

#[tokio::test]
async fn a_start_refused_the_watcher_name_releases_the_notifications_name() {
    let bus = Bus::start("start-refused");
    let holder = bus.client().await;
    holder
        .request_name_with_flags(WATCHER_NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await
        .expect("hold the watcher's name");
    let state_dir = bus.dir.join("state");
    std::fs::create_dir_all(&state_dir).expect("state dir");
    let started = server::start(
        bus.builder(),
        bus.builder(),
        Config {
            state_dir,
            config_dir: bus.dir.join("config"),
            // Nothing listens there: the private interface refuses every caller, as at a start
            // without a system bus.
            system_address: Some(Bus::planned_address("start-refused-system")),
        },
    )
    .await;
    assert!(
        started.is_err(),
        "the start took a name another process owns"
    );

    let observer = DBusProxy::new(&bus.client().await).await.expect("proxy");
    let name = BusName::try_from(NOTIFICATIONS_NAME).expect("name");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while observer.name_has_owner(name.clone()).await.expect("ask") {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{NOTIFICATIONS_NAME} stayed owned after the failed start"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
