//! The rules of NC5 applied on a private bus: by the sender's proven identity (NC4), read again
//! within a second of a hand edit, and a sender whose identity cannot be asked still gets an id
//! in time.

mod common;

use std::time::{Duration, Instant};

use athanor_shelld::server::{NOTIFICATIONS_NAME, PRIVATE_PATH};
use athanor_shelld::wire::WireNotification;
use common::{applies, held, notify, proxy, public, Bus, APP, BAR, NO_UNIT};
use futures_util::StreamExt;
use zbus::fdo::DBusProxy;
use zbus::names::BusName;
use zbus::Proxy;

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
        assert!(
            edited.elapsed() < Duration::from_secs(1),
            "the edit did not apply within a second"
        );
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
    let silenced = || async {
        let ids: Vec<u32> = private.call("Silenced", &()).await.expect("Silenced");
        ids
    };
    assert!(silenced().await.is_empty(), "do not disturb is off");
    private
        .call::<_, _, ()>("SetDoNotDisturb", &(true,))
        .await
        .expect("set");
    assert_eq!(silenced().await, [from_other], "foo has no popup to end");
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

/// `apps/` removed while the daemon runs is made again and watched again, by the daemon or by
/// hand, and a hand edit in it still applies (NC5). Confined, the same holds
/// (`tests/confined.rs`).
#[tokio::test]
async fn an_applications_rules_directory_removed_is_watched_again() {
    let bus = Bus::start("rules-rewatch");
    let apps = bus.config_dir().join("apps");
    std::fs::create_dir_all(&apps).expect("config dir");
    let _daemon = bus.daemon(APP).await;
    let public = public(&bus.client().await).await;
    assert!(held(&public, notify(&public, "before").await).await);
    // Removed: the daemon makes it again.
    std::fs::remove_dir_all(&apps).expect("remove");
    let removed = Instant::now();
    while !apps.is_dir() {
        assert!(removed.elapsed() < Duration::from_secs(1), "not made again");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let rule = apps.join("foo.conf");
    applies(&public, &rule, "allowed=false\n", false).await;
    // Removed and made again by hand, as a restore from a backup would.
    std::fs::remove_dir_all(&apps).expect("remove");
    std::fs::create_dir_all(&apps).expect("again");
    applies(&public, &rule, "allowed=true\n", true).await;
    applies(&public, &rule, "allowed=false\n", false).await;
}

/// The rules' directory itself removed while the daemon runs: the Landlock grant (NC3) is bound
/// to the removed directory, not to its path, so the daemon logs it and ends with a failure,
/// for systemd to start it again (`Restart=on-failure`) under a fresh grant.
#[tokio::test]
async fn the_rules_directory_removed_ends_the_daemon_with_a_failure() {
    let bus = Bus::start("rules-top-removed");
    let runtime_dir = bus.dir.join("runtime");
    std::fs::create_dir_all(&runtime_dir).expect("runtime dir");
    let log = bus.dir.join("daemon.log");
    let mut daemon = tokio::process::Command::new(env!("CARGO_BIN_EXE_athanor-shelld"))
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("XDG_CONFIG_HOME", bus.dir.join("config"))
        .env("XDG_STATE_HOME", bus.dir.join("state"))
        .env("RUNTIME_DIRECTORY", &runtime_dir)
        .env_remove("NOTIFY_SOCKET")
        .env_remove("JOURNAL_STREAM")
        .stderr(std::fs::File::create(&log).expect("log"))
        .kill_on_drop(true)
        .spawn()
        .expect("daemon");
    let observer = DBusProxy::new(&bus.client().await).await.expect("proxy");
    let name = BusName::try_from(NOTIFICATIONS_NAME).expect("name");
    let started = Instant::now();
    while !observer.name_has_owner(name.clone()).await.expect("ask") {
        let shown = std::fs::read_to_string(&log).expect("log");
        assert!(
            daemon.try_wait().expect("wait").is_none(),
            "the daemon ended at start: {shown}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the daemon did not start: {shown}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The second comes before the history's next write is due: only the stop writes it (NC3).
    let sender = public(&bus.client().await).await;
    notify(&sender, "written while it ran").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    notify(&sender, "written at the stop").await;
    // The daemon makes `apps/` again as soon as the removal takes it (`Watch::watch_apps`), so
    // the directory can be refilled between the removal's last unlink and its rmdir: retry.
    let removing = Instant::now();
    loop {
        match std::fs::remove_dir_all(bus.config_dir()) {
            Ok(()) => break,
            Err(err)
                if err.kind() == std::io::ErrorKind::DirectoryNotEmpty
                    && removing.elapsed() < Duration::from_secs(5) =>
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(err) => panic!("remove the rules' directory: {err}"),
        }
    }
    let status = tokio::time::timeout(Duration::from_secs(5), daemon.wait())
        .await
        .expect("the daemon ended in time")
        .expect("wait");
    let shown = std::fs::read_to_string(&log).expect("log");
    assert_eq!(status.code(), Some(1), "{shown}");
    assert!(
        shown.contains("the watch of the notification rules ended"),
        "{shown}"
    );
    let history = bus.dir.join("state/athanor/shelld/notifications.json");
    let history = std::fs::read_to_string(history).expect("the history");
    assert!(
        history.contains("written while it ran") && history.contains("written at the stop"),
        "{history}"
    );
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
    assert_eq!(
        daemon.asked().await,
        start + 2,
        "a failed lookup is not kept"
    );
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
