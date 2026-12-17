//! The rules of NC5 applied on a private bus: by the sender's proven identity (NC4), read again
//! within a second of a hand edit, and a sender whose identity cannot be asked still gets an id
//! in time.

mod common;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use athanor_shelld::server::{NOTIFICATIONS_NAME, NOTIFICATIONS_PATH, PRIVATE_PATH};
use athanor_shelld::wire::WireNotification;
use common::{Bus, APP, BAR, NO_UNIT};
use futures_util::StreamExt;
use zbus::{Connection, Proxy, Variant};

async fn proxy(conn: &Connection, path: &'static str, interface: &'static str) -> Proxy<'static> {
    Proxy::new(conn, NOTIFICATIONS_NAME, path, interface)
        .await
        .expect("proxy")
}

async fn public(conn: &Connection) -> Proxy<'static> {
    proxy(conn, NOTIFICATIONS_PATH, "org.freedesktop.Notifications").await
}

async fn notify(proxy: &Proxy<'_>, summary: &str) -> u32 {
    let hints: HashMap<&str, Variant<'_>> = HashMap::new();
    proxy
        .call(
            "Notify",
            &("app", 0u32, "", summary, "", Vec::<&str>::new(), hints, -1i32),
        )
        .await
        .expect("Notify")
}

/// Whether notification `id` is held: `CloseNotification` closes a held one and refuses any
/// other.
async fn held(proxy: &Proxy<'_>, id: u32) -> bool {
    proxy
        .call::<_, _, ()>("CloseNotification", &(id,))
        .await
        .is_ok()
}

#[tokio::test]
async fn a_hand_edited_rule_applies_to_the_next_notify_within_a_second() {
    let bus = Bus::start("rules-hand-edit");
    let apps = bus.config_dir().join("apps");
    std::fs::create_dir_all(&apps).expect("config dir");
    // The test process runs in `app-athanor-foo@0123.service`: its id is `foo`.
    let _daemon = bus.daemon(APP).await;
    let public = public(&bus.client().await).await;
    let before = notify(&public, "before").await;
    assert!(held(&public, before).await, "no rule: held");
    std::fs::write(apps.join("foo.conf"), "allowed=false\n").expect("hand edit");
    let edited = Instant::now();
    loop {
        let id = notify(&public, "after").await;
        if !held(&public, id).await {
            break;
        }
        assert!(
            edited.elapsed() < Duration::from_secs(1),
            "the edit did not apply within a second"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Another application's rule file does not reach this one.
    std::fs::write(apps.join("foo.conf"), "allowed=true\n").expect("hand edit");
    std::fs::write(apps.join("bar.conf"), "allowed=false\n").expect("hand edit");
    let edited = Instant::now();
    while !held(&public, notify(&public, "again").await).await {
        assert!(edited.elapsed() < Duration::from_secs(1), "the edit did not apply within a second");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn the_rule_of_the_proven_application_applies_and_other_senders_keep_theirs() {
    let bus = Bus::start("rules-identity");
    let config = bus.config_dir();
    std::fs::create_dir_all(config.join("apps")).expect("config dir");
    std::fs::write(config.join("apps/foo.conf"), "popups=false\n").expect("rule");
    std::fs::write(config.join("other.conf"), "bypass_dnd=true\ntimeout=7\n").expect("rule");
    let daemon = bus.daemon(APP).await;
    let app = bus.client().await;
    let from_app = notify(&public(&app).await, "foo's").await;
    // The bar's own connection, from now on in the bar's unit: its notification is from a unit
    // of no application, so "Other applications" decides it.
    daemon.place_in(BAR).await;
    let bar = bus.client().await;
    let from_other = notify(&public(&bar).await, "other's").await;
    let private = proxy(&bar, PRIVATE_PATH, "os.athanor.Notifications1").await;
    let list = || async {
        let (_dnd, listed): (bool, Vec<WireNotification>) =
            private.call("List", &()).await.expect("List");
        listed
    };
    let listed = list().await;
    let find = |listed: &[WireNotification], id| {
        listed
            .iter()
            .find(|n| n.id == id)
            .map(|n| (n.timeout_ms, n.popup_ms_left))
            .expect("listed")
    };
    assert_eq!(find(&listed, from_app).1, 0, "popups=false: listed only");
    let (timeout, left) = find(&listed, from_other);
    assert_eq!(timeout, 7_000, "other.conf's timeout");
    assert!(left > 0 && left <= 7_000, "{left}");
    private
        .call::<_, _, ()>("SetDoNotDisturb", &(true,))
        .await
        .expect("set");
    let listed = list().await;
    assert_eq!(
        find(&listed, from_other).1,
        0,
        "bypass_dnd never applies to other applications"
    );
}

#[tokio::test]
async fn a_query_bus_that_never_answers_still_gets_notify_an_id_in_time() {
    let bus = Bus::start("rules-silent-query");
    let query_bus = Bus::start("rules-silent-query-q");
    let _daemon = bus.daemon_asking(BAR, &query_bus).await;
    let public = public(&bus.client().await).await;
    query_bus.freeze();
    let started = Instant::now();
    let id = tokio::time::timeout(Duration::from_secs(20), notify(&public, "x"))
        .await
        .expect("Notify must be answered");
    assert!(id != 0);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

/// A rules' directory removed while the daemon runs is made again and watched again, by the
/// daemon or by hand, and a hand edit in it still applies.
#[tokio::test]
async fn a_rules_directory_removed_and_made_again_is_watched_again() {
    let bus = Bus::start("rules-rewatch");
    let config = bus.config_dir();
    let apps = config.join("apps");
    std::fs::create_dir_all(&apps).expect("config dir");
    let _daemon = bus.daemon(APP).await;
    let public = public(&bus.client().await).await;
    assert!(held(&public, notify(&public, "before").await).await);
    // Removed: the daemon makes it again.
    std::fs::remove_dir_all(&config).expect("remove");
    let removed = Instant::now();
    while !apps.is_dir() {
        assert!(removed.elapsed() < Duration::from_secs(1), "not made again");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let applies = |rule: &'static str, held_after: bool| {
        let (public, apps) = (&public, &apps);
        async move {
            let edited = Instant::now();
            loop {
                std::fs::write(apps.join("foo.conf"), rule).expect("hand edit");
                if held(public, notify(public, "after").await).await == held_after {
                    return;
                }
                assert!(
                    edited.elapsed() < Duration::from_secs(1),
                    "{rule:?} did not apply within a second"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    applies("allowed=false\n", false).await;
    // Removed and made again by hand, as a restore from a backup would.
    std::fs::remove_dir_all(&config).expect("remove");
    std::fs::create_dir_all(&apps).expect("again");
    applies("allowed=true\n", true).await;
    applies("allowed=false\n", false).await;
}

/// allowed=false: `Notify` returns an id and the bar hears nothing of it (NC5).
#[tokio::test]
async fn a_notification_not_allowed_is_never_announced() {
    let bus = Bus::start("rules-not-announced");
    let config = bus.config_dir();
    std::fs::create_dir_all(config.join("apps")).expect("config dir");
    std::fs::write(config.join("apps/foo.conf"), "allowed=false\n").expect("rule");
    let daemon = bus.daemon(BAR).await;
    let bar = bus.client().await;
    let private = proxy(&bar, PRIVATE_PATH, "os.athanor.Notifications1").await;
    private
        .call::<_, _, (bool, Vec<WireNotification>)>("List", &())
        .await
        .expect("List");
    let mut added = private.receive_signal("Added").await.expect("subscribe");
    daemon.place_in(APP).await;
    let refused = notify(&public(&bus.client().await).await, "refused").await;
    assert_ne!(refused, 0, "an id all the same");
    // Another application's, after it: the first Added the bar hears.
    daemon.place_in("app-athanor-baz@1.service").await;
    let allowed = notify(&public(&bus.client().await).await, "allowed").await;
    let first: WireNotification = tokio::time::timeout(Duration::from_secs(5), added.next())
        .await
        .expect("Added in time")
        .expect("Added")
        .body()
        .deserialize()
        .expect("wire");
    assert_eq!(first.id, allowed, "nothing was announced before it");
}

/// NC4: a sender's identity is asked once for its name and kept; a lookup that failed is not
/// kept, so the next call asks again; another name is asked anew.
#[tokio::test]
async fn an_identity_is_kept_for_its_name_and_a_failed_one_is_not() {
    let bus = Bus::start("rules-known");
    let daemon = bus.daemon(NO_UNIT).await;
    let public = public(&bus.client().await).await;
    let start = daemon.asked().await;
    notify(&public, "a").await;
    notify(&public, "b").await;
    assert_eq!(daemon.asked().await, start + 2, "a failed lookup is not kept");
    daemon.place_in(APP).await;
    notify(&public, "c").await;
    notify(&public, "d").await;
    assert_eq!(daemon.asked().await, start + 3, "a proven identity is kept");
    let other = public_of(&bus).await;
    notify(&other, "e").await;
    assert_eq!(daemon.asked().await, start + 4, "another name is asked");
}

async fn public_of(bus: &Bus) -> Proxy<'static> {
    public(&bus.client().await).await
}
