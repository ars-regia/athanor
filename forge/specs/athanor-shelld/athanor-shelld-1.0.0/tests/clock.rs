//! The events of NC6 that make do not disturb evaluated again, heard on a private stand-in for
//! the system bus: logind's `PrepareForSleep(false)` on resume and timedated's change of
//! `Timezone`. What an evaluation then decides is the state machine's, tested in `dnd`.

mod common;

use std::sync::Arc;
use std::time::Duration;

use athanor_shelld::clock;
use common::Bus;
use tokio::sync::Notify;
use zbus::object_server::SignalEmitter;
use zbus::Connection;

struct FakeLogind;

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl FakeLogind {
    #[zbus(signal)]
    async fn prepare_for_sleep(emitter: &SignalEmitter<'_>, start: bool) -> zbus::Result<()>;
}

struct FakeTimedated {
    zone: String,
}

#[zbus::interface(name = "org.freedesktop.timedate1")]
impl FakeTimedated {
    #[zbus(property)]
    fn timezone(&self) -> String {
        self.zone.clone()
    }
}

/// logind and timedated on `bus`, under their names.
async fn system_services(bus: &Bus) -> Connection {
    bus
        .builder()
        .serve_at("/org/freedesktop/login1", FakeLogind)
        .serve_at(
            "/org/freedesktop/timedate1",
            FakeTimedated {
                zone: "Europe/Rome".into(),
            },
        )
        .name("org.freedesktop.login1")
        .name("org.freedesktop.timedate1")
        .build()
        .await
        .expect("system services")
}

async fn woken(wake: &Notify) -> bool {
    tokio::time::timeout(Duration::from_secs(5), wake.notified())
        .await
        .is_ok()
}

#[tokio::test]
async fn resume_and_a_new_time_zone_each_ask_for_an_evaluation() {
    let bus = Bus::start("clock");
    let services = system_services(&bus).await;
    let wake = Arc::new(Notify::new());
    let watcher = bus.client().await;
    let task = clock::watch_system(&watcher, Arc::clone(&wake))
        .await
        .expect("subscribed");

    let logind = services
        .object_server()
        .interface::<_, FakeLogind>("/org/freedesktop/login1")
        .await
        .expect("logind");
    FakeLogind::prepare_for_sleep(logind.signal_emitter(), false)
        .await
        .expect("PrepareForSleep");
    assert!(woken(&wake).await, "resume");

    let timedated = services
        .object_server()
        .interface::<_, FakeTimedated>("/org/freedesktop/timedate1")
        .await
        .expect("timedated");
    timedated.get_mut().await.zone = "Asia/Tokyo".into();
    timedated
        .get()
        .await
        .timezone_changed(timedated.signal_emitter())
        .await
        .expect("PropertiesChanged");
    assert!(woken(&wake).await, "a new time zone");
    task.abort();
}
