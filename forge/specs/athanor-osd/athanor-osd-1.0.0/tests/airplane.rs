//! `os.athanor.Osd1`'s `SetAirplane` and `UnblockBluetooth` over a private session bus
//! (doc_osd.md OD4): the request reaches the core, and the core's answer reaches the caller.
//!
//! One test in this file: it sets the session bus of the whole process.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use std::{env, fs, process};

use athanor_osd::bus::{self, NAME, PATH};
use athanor_osd::logic::RATE_LIMIT;
use athanor_services::airplane::{Failure, Switch};
use tokio::sync::mpsc;
use tokio::time::timeout;
use zbus::{Connection, DBusError};

const WAIT: Duration = Duration::from_secs(10);

/// Ends the bus with the test, however it ends.
struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        // Teardown: a bus already gone is fine.
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

async fn ask(client: &Connection, switch: Switch) -> zbus::Result<()> {
    let call = async {
        let (to, iface) = (Some(NAME), Some(NAME));
        match switch {
            Switch::Airplane(on) => {
                let body = (on,);
                client
                    .call_method(to, PATH, iface, "SetAirplane", &body)
                    .await
            }
            Switch::UnblockBluetooth => {
                client
                    .call_method(to, PATH, iface, "UnblockBluetooth", &())
                    .await
            }
        }
    };
    timeout(WAIT, call)
        .await
        .expect("answered in time")
        .map(|_| ())
}

fn error(result: zbus::Result<()>) -> (String, String) {
    match result {
        Err(zbus::Error::MethodError(name, text, _)) => {
            (name.to_string(), text.unwrap_or_default())
        }
        Err(zbus::Error::FDO(error)) => (
            error.name().to_string(),
            error.description().unwrap_or_default().to_owned(),
        ),
        other => panic!("not an error of the method: {other:?}"),
    }
}

#[tokio::test]
async fn a_call_answers_what_the_radios_answered() {
    let dir = env::temp_dir().join(format!("athanor-osd-bus-{}", process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    // Its own configuration: the host's has no <listen> element where dbus-broker runs.
    let config = dir.join("bus.conf");
    fs::write(
        &config,
        format!(
            "<busconfig><type>session</type><listen>unix:path={}</listen>\
             <policy context=\"default\"><allow send_destination=\"*\"/>\
             <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
            dir.join("bus").display()
        ),
    )
    .expect("bus.conf");
    let mut daemon = Command::new("dbus-daemon")
        .args(["--nofork", "--nopidfile", "--print-address"])
        .arg(format!("--config-file={}", config.display()))
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon on PATH");
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().expect("stdout"))
        .read_line(&mut address)
        .expect("address");
    let _daemon = Daemon(daemon);
    // The bus listens: its files are no longer needed after the connections below.
    env::set_var("DBUS_SESSION_BUS_ADDRESS", address.trim());

    let (airplanes, mut asked) = mpsc::channel(1);
    let served = bus::serve(
        mpsc::channel(1).0,
        mpsc::channel(1).0,
        mpsc::channel(1).0,
        airplanes,
    );
    let _served = served.await.expect("the interface is served");
    let client = Connection::session().await.expect("a client");
    let busy = Connection::session().await.expect("a second client");
    fs::remove_dir_all(&dir).expect("rm");

    let (on, off) = (Switch::Airplane(true), Switch::Airplane(false));
    for (switch, answer) in [
        (on, Ok(())),
        (off, Err(Failure::OnlyBluetooth("Bluetooth off".to_owned()))),
        (Switch::UnblockBluetooth, Ok(())),
        (
            Switch::UnblockBluetooth,
            Err(Failure::Refused("Bluetooth is still blocked".to_owned())),
        ),
    ] {
        let core = async {
            let ((_, found), reply) = timeout(WAIT, asked.recv())
                .await
                .expect("the core is asked in time")
                .expect("the bus is served");
            assert_eq!(found, switch);
            reply.send(answer.clone()).expect("the caller waits");
        };
        let (answered, ()) = tokio::join!(ask(&client, switch), core);
        match answer {
            Ok(()) => answered.expect("the radios answered"),
            Err(why) => assert_eq!(
                error(answered),
                (
                    "org.freedesktop.DBus.Error.Failed".to_owned(),
                    why.to_string()
                )
            ),
        }
    }

    // The core is behind: a call waits in its queue, and the one after is refused at once.
    let waiting = tokio::spawn({
        let client = client.clone();
        async move { ask(&client, on).await }
    });
    let queued = async {
        while asked.is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(WAIT, queued).await.expect("the call is queued");
    let (name, text) = error(ask(&client, off).await);
    assert_eq!(name, "org.freedesktop.DBus.Error.LimitsExceeded");
    assert!(!text.contains("dialog"), "no dialog was asked: {text}");

    // A caller past the rate limit is refused before the queue is looked at. Twice the limit, as
    // the calls may fall in two windows of a second.
    let mut refused = Vec::new();
    for _ in 0..=2 * RATE_LIMIT {
        refused.push(error(ask(&busy, Switch::UnblockBluetooth).await).1);
    }
    assert!(
        refused.iter().any(|why| why.contains("calls a second")),
        "{refused:?}"
    );

    // The core stops: the call that waited hears so.
    drop(asked);
    let waited = waiting.await.expect("the call returns");
    assert_eq!(error(waited).0, "org.freedesktop.DBus.Error.Failed");
}
