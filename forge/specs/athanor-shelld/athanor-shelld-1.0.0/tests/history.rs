//! The history on disk (doc_notification_center.md NC3), by a daemon in this process: across a
//! stop and a start, and under the retention Settings chooses. The daemon's binary writes at
//! `SIGTERM` through the same `Running::save_history`, which these tests call themselves.

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use athanor_shelld::history::{CORRUPT, FILE};
use athanor_shelld::server::PRIVATE_PATH;
use athanor_shelld::wire::WireNotification;
use common::{notify, proxy, public, Bus, APP, BAR, SETTINGS};
use jiff::Timestamp;
use zbus::{Proxy, Variant};

/// The history's text once it satisfies `wanted`, within five seconds.
async fn written(file: &Path, wanted: impl Fn(&str) -> bool) -> String {
    let since = Instant::now();
    loop {
        // Not there yet, before the first write.
        let text = fs::read_to_string(file).unwrap_or_default();
        if wanted(&text) {
            return text;
        }
        assert!(since.elapsed() < Duration::from_secs(5), "{text}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn entry(id: u32, summary: &str, time: i64) -> String {
    format!(
        r#"{{"id":{id},"app":":other","app_name":"app","summary":"{summary}","body":"","actions":[],"urgency":1,"time":{time},"read":false,"sender":":1.7"}}"#
    )
}

async fn listed(bus: &Bus) -> Vec<WireNotification> {
    let bar = proxy(
        &bus.client().await,
        PRIVATE_PATH,
        "os.athanor.Notifications1",
    )
    .await;
    let (_, listed): (bool, _) = bar.call("List", &()).await.expect("List");
    listed
}

/// NC3: written while the daemon runs, and once more at a stop that comes before the next write
/// is due; the next run continues the ids, keeps the entries and lists none; a file it cannot
/// read is moved away, and it serves.
#[tokio::test]
async fn the_history_outlives_a_stop_and_ids_continue_above_it() {
    let bus = Bus::start("history-first");
    let file = bus.dir.join("state").join(FILE);
    let daemon = bus.daemon(BAR).await;
    let sender = public(&bus.client().await).await;
    let first = notify(&sender, "first").await;
    written(&file, |text| text.contains("\"first\"")).await;
    let second = notify(&sender, "second").await;
    assert_eq!(second, first + 1);
    let before = fs::read_to_string(&file).expect("the history");
    assert!(
        !before.contains("\"second\""),
        "within two seconds: {before}"
    );
    daemon.save_history();
    let text = fs::read_to_string(&file).expect("the history");
    assert!(
        text.contains("\"first\"") && text.contains("\"second\""),
        "{text}"
    );

    // Another run of the daemon, on a bus of its own, finds that file.
    let bus = Bus::start("history-second");
    let file = bus.dir.join("state").join(FILE);
    fs::create_dir_all(bus.dir.join("state")).expect("state dir");
    fs::write(&file, &text).expect("the history");
    let _daemon = bus.daemon(BAR).await;
    assert!(listed(&bus).await.is_empty(), "the bar shows none of them");
    let third = notify(&public(&bus.client().await).await, "third").await;
    assert_eq!(third, second + 1, "ids continue");
    let text = written(&file, |text| text.contains("\"third\"")).await;
    assert!(
        text.contains("\"first\"") && text.contains("\"second\""),
        "{text}"
    );

    let bus = Bus::start("history-corrupt");
    let state = bus.dir.join("state");
    fs::create_dir_all(&state).expect("state dir");
    fs::write(state.join(FILE), "{").expect("a file cut short");
    let leftover = state.join(format!(".{FILE}.7.0.athanor-tmp"));
    fs::write(&leftover, "{").expect("a write cut short");
    let _daemon = bus.daemon(BAR).await;
    assert!(!leftover.exists(), "what a killed writer left");
    let moved = fs::read_to_string(state.join(CORRUPT)).expect("moved away");
    assert_eq!(moved, "{");
    notify(&public(&bus.client().await).await, "again").await;
    written(&state.join(FILE), |text| text.contains("\"again\"")).await;
}

/// NC3 and NC5: what is never kept is not in the file; the retention applies at start and, when
/// Settings changes it, at once.
#[tokio::test]
async fn settings_chooses_how_long_and_nothing_muted_or_passing_is_kept() {
    let bus = Bus::start("history-retention");
    let file = bus.dir.join("state").join(FILE);
    fs::create_dir_all(bus.dir.join("state")).expect("state dir");
    let now = Timestamp::now().as_millisecond();
    let days = |days: i64| now - days * 24 * 3600 * 1000;
    let kept = [
        entry(40, "of last month", days(20)),
        entry(41, "of this week", days(3)),
        entry(42, "of today", now - 1000),
    ];
    let text = format!(r#"{{"version":1,"entries":[{}]}}"#, kept.join(","));
    fs::write(&file, text).expect("the history");
    let apps = bus.config_dir().join("apps");
    fs::create_dir_all(&apps).expect("config dir");
    fs::write(apps.join("foo.conf"), "allowed=false\n").expect("rule");

    let daemon = bus.daemon(BAR).await;
    written(&file, |text| !text.contains("of last month")).await;

    daemon.place_in(APP).await;
    let muted = notify(&public(&bus.client().await).await, "muted").await;
    assert_eq!(muted, 43, "an id all the same");
    daemon.place_in(BAR).await;
    let sender = public(&bus.client().await).await;
    send(&sender, "passing", "transient", Variant::from(true)).await;
    // As `notify-send -h int:transient:1` and `-h byte:transient:1` send it.
    send(&sender, "passing int", "transient", Variant::from(1i32)).await;
    send(&sender, "passing byte", "transient", Variant::from(1u8)).await;
    send(&sender, "lasting", "transient", Variant::from(0i32)).await;
    let pixels = (
        1i32,
        1i32,
        4i32,
        true,
        8i32,
        4i32,
        vec![201u8, 202, 203, 204],
    );
    send(&sender, "pictured", "image-data", Variant::from(pixels)).await;
    let text = written(&file, |text| text.contains("pictured")).await;
    assert!(
        !text.contains("muted") && !text.contains("passing"),
        "{text}"
    );
    assert!(text.contains("lasting"), "{text}");
    // The pixels as JSON would hold them; one alone could be part of a time.
    assert!(!text.contains("201,202,203,204"), "{text}");

    daemon.place_in(SETTINGS).await;
    let settings = proxy(
        &bus.client().await,
        PRIVATE_PATH,
        "os.athanor.Notifications1",
    )
    .await;
    settings
        .call::<_, _, ()>("SetSetting", &("retention", "1"))
        .await
        .expect("SetSetting");
    let text = written(&file, |text| !text.contains("of this week")).await;
    assert!(
        text.contains("of today") && text.contains("pictured"),
        "{text}"
    );
    let now: HashMap<String, String> = settings.call("Settings", &()).await.expect("Settings");
    assert_eq!(now["retention"], "1");
}

/// NC3: past the last id the count starts again, and neither a notification shown nor a muted one
/// takes the id of an entry, which it would replace.
#[tokio::test]
async fn an_id_the_history_keeps_is_not_given_again() {
    let bus = Bus::start("history-ids");
    let file = bus.dir.join("state").join(FILE);
    fs::create_dir_all(bus.dir.join("state")).expect("state dir");
    let now = Timestamp::now().as_millisecond();
    let kept = [
        entry(u32::MAX, "the last", now),
        entry(1, "the first", now),
        entry(3, "the third", now),
    ];
    let text = format!(r#"{{"version":1,"entries":[{}]}}"#, kept.join(","));
    fs::write(&file, text).expect("the history");
    let apps = bus.config_dir().join("apps");
    fs::create_dir_all(&apps).expect("config dir");
    fs::write(apps.join("foo.conf"), "allowed=false\n").expect("rule");

    let daemon = bus.daemon(APP).await;
    let muted = notify(&public(&bus.client().await).await, "muted").await;
    assert_eq!(muted, 2, "1 is kept");
    daemon.place_in(BAR).await;
    let shown = notify(&public(&bus.client().await).await, "shown").await;
    assert_eq!(shown, 4, "3 is kept");
    let text = written(&file, |text| text.contains("shown")).await;
    for summary in ["the last", "the first", "the third"] {
        assert!(text.contains(summary), "{text}");
    }
}

async fn send(proxy: &Proxy<'_>, summary: &str, hint: &str, value: Variant<'_>) {
    let hints = HashMap::from([(hint, value)]);
    proxy
        .call::<_, _, u32>(
            "Notify",
            &(
                "app",
                0u32,
                "",
                summary,
                "",
                Vec::<&str>::new(),
                hints,
                -1i32,
            ),
        )
        .await
        .expect("Notify");
}
