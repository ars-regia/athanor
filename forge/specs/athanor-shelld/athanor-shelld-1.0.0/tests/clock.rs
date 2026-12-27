//! The events of NC6 that make do not disturb evaluated again, heard on a private stand-in for
//! the system bus: logind's `PrepareForSleep(false)` on resume and timedated's change of
//! `Timezone`; and the driver that evaluates again when the schedule changes on disk. What an
//! evaluation decides is the state machine's, tested in `dnd`.

mod common;

use std::sync::Arc;
use std::time::Duration;

use athanor_shelld::clock;
use athanor_shelld::server::{NOTIFICATIONS_NAME, PRIVATE_PATH};
use athanor_shelld::wire::WireNotification;
use common::{Bus, BAR};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use tokio::sync::Notify;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, Proxy};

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
    bus.builder()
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
    let wake = Arc::new(Notify::new());
    let watcher = bus.client().await;
    // Subscribed before either service owns its name: timedated starts on demand, after the
    // daemon.
    let task = clock::watch_system(&watcher, Arc::clone(&wake))
        .await
        .expect("subscribed");
    let services = system_services(&bus).await;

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

/// A schedule written while the daemon runs, around the local time now, turns do not disturb on
/// within a second: the change wakes the driver, which evaluates again.
#[tokio::test]
async fn a_schedule_written_while_running_is_in_effect_within_a_second() {
    let bus = Bus::start("clock-driver");
    let _daemon = bus.daemon(BAR).await;
    let private = Proxy::new(
        &bus.client().await,
        NOTIFICATIONS_NAME,
        PRIVATE_PATH,
        "os.athanor.Notifications1",
    )
    .await
    .expect("proxy");
    let dnd = || async {
        private
            .call::<_, _, (bool, Vec<WireNotification>)>("List", &())
            .await
            .expect("List")
            .0
    };
    assert!(!dnd().await);
    let now = Timestamp::now().to_zoned_datetime(TimeZone::system());
    let at = |minutes: i64| {
        let time = now
            .checked_add(SignedDuration::from_mins(minutes))
            .expect("a time")
            .time();
        format!("{:02}:{:02}", time.hour(), time.minute())
    };
    std::fs::write(
        bus.config_dir().join("notifications.conf"),
        format!("dnd_schedule=true\ndnd_from={}\ndnd_to={}\n", at(-1), at(2)),
    )
    .expect("write");
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    while !dnd().await {
        assert!(
            std::time::Instant::now() < deadline,
            "not in effect within a second"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
