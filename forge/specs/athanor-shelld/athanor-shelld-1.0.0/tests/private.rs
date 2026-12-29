//! `os.athanor.Notifications1` as doc_notification_center.md NC8 has it, on a private bus: who may
//! call each method, where each signal goes, the rules and the settings, and do not disturb.
//! Each refusal is checked by its error name, and each method refused to one unit is answered to
//! another in the same test, so that a method that does not exist cannot pass for a refused one.

mod common;

use std::collections::HashMap;
use std::fs;
use std::time::{Duration, Instant};

use athanor_shelld::server::PRIVATE_PATH;
use athanor_shelld::wire::WireNotification;
use common::{held, notify, proxy, public, Bus, Daemon, BAR, SETTINGS};
use futures_util::StreamExt;
use jiff::Timestamp;
use zbus::{Connection, DBusError, MessageStream, Proxy};

const DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const NOT_SUPPORTED: &str = "org.freedesktop.DBus.Error.NotSupported";
const IO_ERROR: &str = "org.freedesktop.DBus.Error.IOError";
/// The answer of an admitted caller's call.
const OK: &str = "";

/// Every method of the interface, in the order [`call_all`] calls them.
const METHODS: [&str; 12] = [
    "List",
    "Silenced",
    "Close",
    "InvokeAction",
    "ReportFullscreen",
    "DoNotDisturb",
    "SetDoNotDisturb",
    "SetDoNotDisturbUntil",
    "Rules",
    "SetRule",
    "Settings",
    "SetSetting",
];

type Dnd = (bool, String, u64, HashMap<String, String>);

async fn private(conn: &Connection) -> Proxy<'static> {
    proxy(conn, PRIVATE_PATH, "os.athanor.Notifications1").await
}

/// The D-Bus error name of a call, [`OK`] when it succeeded.
fn error(answer: zbus::Result<zbus::Message>) -> String {
    match answer {
        Ok(_) => OK.into(),
        Err(zbus::Error::MethodError(name, _, _)) => name.as_str().to_owned(),
        // A proxy turns the standard names into their variants.
        Err(zbus::Error::FDO(err)) => err.name().as_str().to_owned(),
        Err(other) => panic!("not a method error: {other}"),
    }
}

/// Each method called once with arguments that do not succeed by chance: the error names.
/// `Close` and `InvokeAction` name a notification that is not held, so an admitted caller gets
/// `InvalidArgs`.
async fn call_all(private: &Proxy<'_>) -> Vec<(&'static str, String)> {
    let mut answers = Vec::new();
    for method in METHODS {
        let answer = match method {
            "Close" => private.call_method(method, &(999u32, 2u32)).await,
            "InvokeAction" => private.call_method(method, &(999u32, "default", "")).await,
            "ReportFullscreen" => private.call_method(method, &(true, false)).await,
            "SetDoNotDisturb" => private.call_method(method, &(false,)).await,
            "SetDoNotDisturbUntil" => private.call_method(method, &(0u64,)).await,
            "Rules" => private.call_method(method, &(":other",)).await,
            "SetRule" => {
                private
                    .call_method(method, &(":system", "popups", "true"))
                    .await
            }
            "SetSetting" => private.call_method(method, &("timeout_low", "5")).await,
            _ => private.call_method(method, &()).await,
        };
        answers.push((method, error(answer)));
    }
    answers
}

/// The signals of the private interface that reach `conn`, by a broad match rule.
async fn signals(conn: &Connection) -> MessageStream {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("os.athanor.Notifications1")
        .build()
        .expect("a match rule");
    MessageStream::for_match_rule(rule, conn, None)
        .await
        .expect("match rule")
}

/// The next signal's message, within five seconds.
async fn next(stream: &mut MessageStream) -> zbus::Message {
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("a signal within five seconds")
        .expect("open")
        .expect("message")
}

fn member(message: &zbus::Message) -> String {
    message
        .header()
        .member()
        .map(ToString::to_string)
        .expect("member")
}

/// The next signal, which must be `DoNotDisturbChanged`.
async fn next_dnd(stream: &mut MessageStream) -> Dnd {
    let message = next(stream).await;
    assert_eq!(member(&message), "DoNotDisturbChanged");
    message.body().deserialize().expect("(bsta{ss})")
}

/// The next signal, which must be `RulesChanged`: its application.
async fn next_rules(stream: &mut MessageStream) -> String {
    let message = next(stream).await;
    assert_eq!(member(&message), "RulesChanged");
    message.body().deserialize().expect("(s)")
}

/// No signal reaches `stream` for 300 ms.
async fn silent(stream: &mut MessageStream) {
    if let Ok(Some(Ok(message))) =
        tokio::time::timeout(Duration::from_millis(300), stream.next()).await
    {
        panic!("an unexpected {}", member(&message));
    }
}

/// The bar's connection and Settings', each with an admitted call made, the daemon left with
/// this process in Settings' unit.
async fn both(bus: &Bus, daemon: &Daemon) -> (Connection, Connection) {
    daemon.place_in(BAR).await;
    let bar = bus.client().await;
    dnd(&private(&bar).await).await;
    daemon.place_in(SETTINGS).await;
    let settings = bus.client().await;
    dnd(&private(&settings).await).await;
    (bar, settings)
}

async fn dnd(private: &Proxy<'_>) -> Dnd {
    private
        .call("DoNotDisturb", &())
        .await
        .expect("DoNotDisturb")
}

fn strings(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

#[tokio::test]
async fn each_method_answers_the_units_nc8_admits_and_no_other() {
    let bus = Bus::start("private-table");
    let daemon = bus.daemon(BAR).await;
    let bar = call_all(&private(&bus.client().await).await).await;
    daemon.place_in(SETTINGS).await;
    let settings = call_all(&private(&bus.client().await).await).await;
    let expected = [
        // An admitted `Close`, `InvokeAction` and `SetDoNotDisturbUntil` refuse the argument.
        ("List", OK, DENIED),
        ("Silenced", OK, DENIED),
        ("Close", INVALID, DENIED),
        ("InvokeAction", INVALID, DENIED),
        ("ReportFullscreen", OK, DENIED),
        ("DoNotDisturb", OK, OK),
        ("SetDoNotDisturb", OK, OK),
        ("SetDoNotDisturbUntil", INVALID, INVALID),
        ("Rules", DENIED, OK),
        ("SetRule", DENIED, OK),
        ("Settings", DENIED, OK),
        ("SetSetting", DENIED, OK),
    ];
    for (at, (method, for_bar, for_settings)) in expected.into_iter().enumerate() {
        assert_eq!(bar[at], (method, for_bar.to_owned()), "the bar");
        assert_eq!(settings[at], (method, for_settings.to_owned()), "Settings");
    }

    // Every other unit, and the two units running another executable, are refused every method.
    for (unit, exec) in [
        (
            "athanor-control-center.service",
            "/usr/bin/athanor-control-center",
        ),
        ("athanor-lock.service", "/usr/bin/athanor-lock"),
        (common::APP, "/usr/bin/foo"),
        (BAR, "/usr/bin/athanor-settings"),
        (SETTINGS, "/usr/bin/athanor-bar"),
        (SETTINGS, "/usr/bin/python3"),
    ] {
        daemon.place(unit, exec).await;
        for (method, answer) in call_all(&private(&bus.client().await).await).await {
            assert_eq!(answer, DENIED, "{method} of {unit} running {exec}");
        }
    }
}

#[tokio::test]
async fn settings_hears_of_state_and_rules_and_never_of_a_notification() {
    let bus = Bus::start("private-audience");
    let daemon = bus.daemon(BAR).await;
    let (bar, settings) = both(&bus, &daemon).await;
    let (mut to_bar, mut to_settings) = (signals(&bar).await, signals(&settings).await);
    let public = public(&bus.client().await).await;
    let id = notify(&public, "secret").await;
    assert!(held(&public, id).await, "held, then closed");
    for name in ["Added", "Closed"] {
        assert_eq!(member(&next(&mut to_bar).await), name);
    }
    silent(&mut to_settings).await;

    private(&settings)
        .await
        .call::<_, _, ()>("SetDoNotDisturb", &(true,))
        .await
        .expect("SetDoNotDisturb");
    assert!(next_dnd(&mut to_bar).await.0);
    assert!(next_dnd(&mut to_settings).await.0);
    private(&settings)
        .await
        .call::<_, _, ()>("SetRule", &("org.example.App", "popups", "false"))
        .await
        .expect("SetRule");
    assert_eq!(next_rules(&mut to_bar).await, "org.example.App");
    assert_eq!(next_rules(&mut to_settings).await, "org.example.App");
}

#[tokio::test]
async fn signals_follow_the_last_admitted_call_and_a_refused_one_moves_nothing() {
    let bus = Bus::start("private-destination");
    let daemon = bus.daemon(BAR).await;
    let (first, second) = (bus.client().await, bus.client().await);
    let (mut to_first, mut to_second) = (signals(&first).await, signals(&second).await);
    let public = public(&bus.client().await).await;
    dnd(&private(&first).await).await;

    // Refused: a method the bar may not call, then any method from another unit.
    let refused = private(&second).await.call_method("Settings", &()).await;
    assert_eq!(error(refused), DENIED);
    daemon
        .place("athanor-lock.service", "/usr/bin/athanor-lock")
        .await;
    let refused = private(&second).await.call_method("List", &()).await;
    assert_eq!(error(refused), DENIED);
    notify(&public, "one").await;
    assert_eq!(member(&next(&mut to_first).await), "Added");
    silent(&mut to_second).await;

    // Admitted: the second connection takes the first's place.
    daemon.place_in(BAR).await;
    dnd(&private(&second).await).await;
    notify(&public, "two").await;
    assert_eq!(member(&next(&mut to_second).await), "Added");
    silent(&mut to_first).await;
}

#[tokio::test]
async fn settings_reads_and_writes_the_keys_the_daemon_applies() {
    let bus = Bus::start("private-settings");
    let daemon = bus.daemon(BAR).await;
    daemon.place_in(SETTINGS).await;
    let settings = private(&bus.client().await).await;
    let defaults = [
        ("timeout_low", "5"),
        ("timeout_normal", "5"),
        ("dnd_schedule", "false"),
        ("dnd_from", "22:00"),
        ("dnd_to", "07:00"),
        ("dnd_days", "mon,tue,wed,thu,fri,sat,sun"),
        ("dnd_fullscreen", "true"),
        ("dnd_screen_sharing", "true"),
        ("retention", "7"),
    ];
    let read = || async {
        settings
            .call::<_, _, HashMap<String, String>>("Settings", &())
            .await
            .expect("Settings")
    };
    assert_eq!(read().await, strings(&defaults));

    let file = bus.config_dir().join("notifications.conf");
    for (key, value, name) in [
        ("sound", "false", NOT_SUPPORTED),
        ("popup_corner", "bar", NOT_SUPPORTED),
        ("private_popups", "true", NOT_SUPPORTED),
        ("nonsense", "1", INVALID),
        ("timeout_low", "0", INVALID),
        ("timeout_low", "121", INVALID),
        ("retention", "2", INVALID),
        ("dnd_days", "", INVALID),
        ("dnd_from", "25:00", INVALID),
        // The window's end, in effect by default: NC6's "never equal".
        ("dnd_from", "07:00", INVALID),
        ("dnd_to", "22:00", INVALID),
    ] {
        let answer = settings.call_method("SetSetting", &(key, value)).await;
        assert_eq!(error(answer), name, "{key}={value}");
        assert!(!file.exists(), "{key}={value} was written");
    }
    for (key, value) in [("timeout_low", "9"), ("dnd_days", "sun,mon")] {
        settings
            .call::<_, _, ()>("SetSetting", &(key, value))
            .await
            .expect("SetSetting");
    }
    assert_eq!(
        fs::read_to_string(&file).expect("notifications.conf"),
        "timeout_low=9\ndnd_days=sun,mon\n"
    );
    let now = read().await;
    assert_eq!(now["timeout_low"], "9");
    assert_eq!(now["dnd_days"], "mon,sun");

    // A write that fails: the file is not one the daemon can read whole and replace.
    fs::remove_file(&file).expect("remove");
    fs::create_dir(&file).expect("a directory in the file's place");
    let before = Instant::now();
    while read().await["timeout_low"] == "9" {
        assert!(before.elapsed() < Duration::from_secs(1), "not read again");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let answer = settings
        .call_method("SetSetting", &("timeout_low", "3"))
        .await;
    assert_eq!(error(answer), IO_ERROR);
    assert_eq!(read().await, strings(&defaults), "memory changed");
}

#[tokio::test]
async fn rules_are_read_written_and_announced_once() {
    let bus = Bus::start("private-rules");
    let daemon = bus.daemon(BAR).await;
    let (_bar, client) = both(&bus, &daemon).await;
    let mut heard = signals(&client).await;
    let settings = private(&client).await;
    let read = |app: &'static str| {
        let settings = settings.clone();
        async move {
            settings
                .call::<_, _, HashMap<String, String>>("Rules", &(app,))
                .await
                .expect("Rules")
        }
    };
    let rule = |popups, timeout| {
        strings(&[
            ("allowed", "true"),
            ("popups", popups),
            ("bypass_dnd", "false"),
            ("timeout", timeout),
        ])
    };
    assert_eq!(read("org.example.App").await, rule("true", "app"));
    assert_eq!(read(":system").await, rule("true", "app"));
    let mut other = rule("true", "app");
    other.remove("bypass_dnd");
    assert_eq!(
        read(":other").await,
        other,
        "bypass_dnd never applies there"
    );
    for app in ["", ":nobody", "../notifications", ".hidden"] {
        assert_eq!(error(settings.call_method("Rules", &(app,)).await), INVALID);
        let answer = settings
            .call_method("SetRule", &(app, "popups", "false"))
            .await;
        assert_eq!(error(answer), INVALID, "{app:?}");
    }

    for (app, key, value, name) in [
        (":other", "bypass_dnd", "true", INVALID),
        ("org.example.App", "nonsense", "1", INVALID),
        ("org.example.App", "popups", "maybe", INVALID),
        (
            "org.example.App",
            "popups",
            "true\nbypass_dnd=true",
            INVALID,
        ),
        ("org.example.App", "sound", "false", NOT_SUPPORTED),
        ("org.example.App", "lock_screen", "all", NOT_SUPPORTED),
    ] {
        let answer = settings.call_method("SetRule", &(app, key, value)).await;
        assert_eq!(error(answer), name, "{app} {key}={value}");
    }
    let file = bus.config_dir().join("apps/org.example.App.conf");
    assert!(!file.exists() && !bus.config_dir().join("other.conf").exists());
    silent(&mut heard).await;

    // Written, in memory at the answer, and announced once: the file's own event says nothing new.
    settings
        .call::<_, _, ()>("SetRule", &("org.example.App", "popups", "false"))
        .await
        .expect("SetRule");
    assert_eq!(read("org.example.App").await, rule("false", "app"));
    assert_eq!(
        fs::read_to_string(&file).expect("the rule"),
        "popups=false\n"
    );
    assert_eq!(next_rules(&mut heard).await, "org.example.App");
    silent(&mut heard).await;

    // A hand edit is announced too.
    let edited = file.with_extension("tmp");
    fs::write(&edited, "popups=false\ntimeout=7\n").expect("hand edit");
    fs::rename(&edited, &file).expect("rename");
    assert_eq!(next_rules(&mut heard).await, "org.example.App");
    assert_eq!(read("org.example.App").await, rule("false", "7"));
    silent(&mut heard).await;

    // A write that fails changes nothing in memory and announces nothing.
    fs::remove_file(&file).expect("remove");
    fs::create_dir(&file).expect("a directory in the file's place");
    assert_eq!(next_rules(&mut heard).await, "org.example.App");
    let answer = settings
        .call_method("SetRule", &("org.example.App", "popups", "false"))
        .await;
    assert_eq!(error(answer), IO_ERROR);
    assert_eq!(read("org.example.App").await, rule("true", "app"));
    silent(&mut heard).await;
}

#[tokio::test]
async fn do_not_disturb_is_read_set_until_a_time_and_announced_once_per_change() {
    let bus = Bus::start("private-dnd");
    let daemon = bus.daemon(BAR).await;
    let (_bar, client) = both(&bus, &daemon).await;
    let mut heard = signals(&client).await;
    let settings = private(&client).await;
    let unavailable = strings(&[("fullscreen", "no-bar"), ("screen-sharing", "no-portal")]);
    let off = (false, String::new(), 0, unavailable.clone());
    assert_eq!(dnd(&settings).await, off);

    let now = u64::try_from(Timestamp::now().as_second()).expect("after 1970");
    for until in [0, now - 60, now + 25 * 3600 + 60, u64::MAX] {
        let answer = settings
            .call_method("SetDoNotDisturbUntil", &(until,))
            .await;
        assert_eq!(error(answer), INVALID, "{until}");
    }
    assert_eq!(dnd(&settings).await, off);
    silent(&mut heard).await;

    // By a call: once, though the call evaluates the state and so does the driver.
    let until = now + 3600;
    let on = (true, "manual".to_owned(), until, unavailable.clone());
    let set = settings
        .call::<_, _, ()>("SetDoNotDisturbUntil", &(until,))
        .await;
    set.expect("SetDoNotDisturbUntil");
    assert_eq!(dnd(&settings).await, on, "in effect at the answer");
    assert_eq!(next_dnd(&mut heard).await, on);
    silent(&mut heard).await;
    // The same again is no change.
    let set = settings
        .call::<_, _, ()>("SetDoNotDisturbUntil", &(until,))
        .await;
    set.expect("SetDoNotDisturbUntil");
    silent(&mut heard).await;
    let set = settings
        .call::<_, _, ()>("SetDoNotDisturb", &(false,))
        .await;
    set.expect("SetDoNotDisturb");
    assert_eq!(next_dnd(&mut heard).await, off);

    // By its own end, with no call.
    let until = u64::try_from(Timestamp::now().as_second()).expect("after 1970") + 2;
    let set = settings
        .call::<_, _, ()>("SetDoNotDisturbUntil", &(until,))
        .await;
    set.expect("SetDoNotDisturbUntil");
    assert_eq!(next_dnd(&mut heard).await.2, until);
    assert_eq!(next_dnd(&mut heard).await, off);

    for (key, value) in window_writes(jiff::ZonedDateTime::now().time()) {
        let set = settings
            .call::<_, _, ()>("SetSetting", &(key, value.as_str()))
            .await;
        set.expect("SetSetting");
    }
    silent(&mut heard).await;
    let set = settings
        .call::<_, _, ()>("SetSetting", &("dnd_schedule", "true"))
        .await;
    set.expect("SetSetting");
    assert_eq!(
        next_dnd(&mut heard).await,
        (true, "schedule".to_owned(), 0, unavailable)
    );
    silent(&mut heard).await;
}

/// The writes that set, at `now`, a window of all but a minute some hours away: it holds now
/// whatever the time is and at whatever second the test runs.
fn window_writes(now: jiff::civil::Time) -> [(&'static str, String); 2] {
    let away = now.wrapping_add(jiff::Span::new().hours(6));
    let clock = |time: jiff::civil::Time| format!("{:02}:{:02}", time.hour(), time.minute());
    let from = away.wrapping_add(jiff::Span::new().minutes(1));
    let mut writes = [("dnd_from", clock(from)), ("dnd_to", clock(away))];
    // A new start equal to the default end would be refused: the new end goes first then.
    if writes[0].1 == "07:00" {
        writes.reverse();
    }
    writes
}

/// shelld refuses a window whose two ends are the same, also between the two writes, over the
/// default window of 22:00 to 07:00.
#[test]
fn the_test_window_is_never_empty_between_its_writes() {
    for (hour, minute) in [(0, 59), (15, 59), (16, 0), (12, 0)] {
        let (mut from, mut to) = ("22:00".to_owned(), "07:00".to_owned());
        for (key, value) in window_writes(jiff::civil::time(hour, minute, 30, 0)) {
            match key {
                "dnd_from" => from = value,
                _ => to = value,
            }
            assert_ne!(from, to, "at {hour:02}:{minute:02}, after writing {key}");
        }
    }
}

#[tokio::test]
async fn the_bar_s_report_counts_until_that_bar_leaves_the_bus() {
    let bus = Bus::start("private-fullscreen");
    let daemon = bus.daemon(BAR).await;
    let (bar, client) = both(&bus, &daemon).await;
    let mut heard = signals(&client).await;
    let settings = private(&client).await;
    let state = |on: bool, why: Option<&str>| {
        let mut unavailable = strings(&[("screen-sharing", "no-portal")]);
        unavailable.extend(why.map(|why| ("fullscreen".to_owned(), why.to_owned())));
        let reason = if on { "fullscreen" } else { "" };
        (on, reason.to_owned(), 0u64, unavailable)
    };
    let report = |bar: Connection, available: bool, active: bool| {
        let daemon = &daemon;
        async move {
            daemon.place_in(BAR).await;
            private(&bar)
                .await
                .call::<_, _, ()>("ReportFullscreen", &(available, active))
                .await
                .expect("ReportFullscreen");
            daemon.place_in(SETTINGS).await;
        }
    };
    assert_eq!(dnd(&settings).await, state(false, Some("no-bar")));
    report(bar.clone(), false, false).await;
    assert_eq!(
        next_dnd(&mut heard).await,
        state(false, Some("not-reported"))
    );
    report(bar.clone(), true, true).await;
    assert_eq!(next_dnd(&mut heard).await, state(true, None));
    assert_eq!(dnd(&settings).await, state(true, None));
    report(bar.clone(), true, false).await;
    assert_eq!(next_dnd(&mut heard).await, state(false, None));
    report(bar.clone(), true, true).await;
    assert_eq!(next_dnd(&mut heard).await, state(true, None));

    // A bar started again calls before the old one's name is seen to leave: what the old one
    // reported no longer holds, and its leaving then does not end what the new one reports.
    let again = bus.client().await;
    daemon.place_in(BAR).await;
    private(&again)
        .await
        .call::<_, _, (bool, Vec<WireNotification>)>("List", &())
        .await
        .expect("List");
    daemon.place_in(SETTINGS).await;
    assert_eq!(next_dnd(&mut heard).await, state(false, Some("no-bar")));
    report(again.clone(), true, true).await;
    assert_eq!(next_dnd(&mut heard).await, state(true, None));
    bar.close().await.expect("the old bar leaves");
    silent(&mut heard).await;
    again.close().await.expect("the bar leaves");
    assert_eq!(next_dnd(&mut heard).await, state(false, Some("no-bar")));
    silent(&mut heard).await;
}

/// Waits until `holds` answers true, at most five seconds.
async fn until<F: std::future::Future<Output = bool>>(what: &str, holds: impl Fn() -> F) {
    let since = Instant::now();
    while !holds().await {
        assert!(since.elapsed() < Duration::from_secs(5), "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// NC6: a bar that leaves the bus after the bus has vouched for it, and before its admission is
/// over, reports nothing that would then hold with no bar to take it back.
#[tokio::test]
async fn a_bar_that_leaves_while_it_is_admitted_reports_nothing() {
    let bus = Bus::start("private-left");
    let daemon = bus.daemon(BAR).await;
    let observer = bus.client().await;
    let names = zbus::fdo::DBusProxy::new(&observer).await.expect("the bus");
    let bar = bus.client().await;
    let name = bar.unique_name().expect("a name").to_owned();
    let service = daemon.service().await;
    let unanswered = service.get_mut().await;
    let asked = daemon.asked().await;
    let report = tokio::spawn({
        let bar = bar.clone();
        async move {
            private(&bar)
                .await
                .call_method("ReportFullscreen", &(true, true))
                .await
        }
    });
    // Each of the admission's two questions about the unit comes after one to the bus.
    until("the admission waits for the unit", || async {
        daemon.asked().await >= asked + 2
    })
    .await;
    report.abort();
    assert!(report.await.is_err_and(|err| err.is_cancelled()));
    bar.close().await.expect("the bar leaves");
    until("the bar left the bus", || async {
        !names
            .name_has_owner(name.as_ref().into())
            .await
            .expect("NameHasOwner")
    })
    .await;
    // The daemon hears of it too, then of the unit.
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(unanswered);
    tokio::time::sleep(Duration::from_millis(300)).await;

    daemon.place_in(SETTINGS).await;
    let (on, _, _, unavailable) = dnd(&private(&observer).await).await;
    assert!(!on, "the report of a bar that left holds");
    assert_eq!(unavailable["fullscreen"], "no-bar");
}
