//! `athanor_sulphur_client::outputs` against a fake `zwlr_output_manager_v1` on a socket pair:
//! the heads it lists, the answers to a configuration, and the text of a configuration.

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use athanor_sulphur_client::outputs::{Configuration, HeadConfig, Outcome, Outputs, Transform};
use athanor_sulphur_client::Error;
use wayland_protocols_wlr::output_management::v1::server::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{AdaptiveSyncState, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::ZwlrOutputModeV1,
};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::protocol::wl_output;
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource,
};

/// How the fake answers an apply.
#[derive(Clone, Copy, PartialEq)]
enum Answer {
    Succeed,
    Fail,
    Cancel,
    /// The apply is taken and never answered.
    Silent,
}

/// What a configuration head was asked, as the fake records it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Asked {
    head: String,
    enabled: bool,
    mode: Option<(i32, i32, i32)>,
    custom: bool,
    position: Option<(i32, i32)>,
    scale: Option<f64>,
    transform: Option<u32>,
    adaptive_sync: Option<bool>,
}

/// A mode as the fake announces it: width, height and refresh in mHz.
type ModeSize = (i32, i32, i32);
/// A head announced: its resource, its connector name and its modes.
type Announced = (ZwlrOutputHeadV1, String, Vec<(ZwlrOutputModeV1, ModeSize)>);
/// A head to announce: name, modes, adaptive sync, position and scale.
type Plan<'a> = (&'a str, &'a [ModeSize], bool, (i32, i32), f64);

struct Fake {
    answer: Answer,
    applied: Arc<Mutex<Vec<Vec<Asked>>>>,
    heads: Vec<Announced>,
    asking: Vec<Asked>,
    configuring: Vec<(ZwlrOutputConfigurationHeadV1, usize)>,
}

struct NoData;
impl ClientData for NoData {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

/// The two heads the fake reports: a panel with no adaptive sync reported, and a monitor
/// with two modes and adaptive sync.
fn announce(state: &mut Fake, dh: &DisplayHandle, client: &Client, manager: &ZwlrOutputManagerV1) {
    let heads: [Plan<'_>; 2] = [
        ("eDP-1", &[(1920, 1200, 60_000)], false, (0, 0), 1.25),
        (
            "HDMI-A-1",
            &[(3840, 2160, 60_000), (1920, 1080, 50_000)],
            true,
            (1536, 0),
            1.0,
        ),
    ];
    for (name, modes, sync, (x, y), scale) in heads {
        let Ok(head) =
            client.create_resource::<ZwlrOutputHeadV1, (), Fake>(dh, manager.version(), ())
        else {
            return;
        };
        manager.head(&head);
        head.name(name.into());
        head.description(format!("{name} monitor"));
        head.make("DEL".into());
        head.model("U2720Q".into());
        head.serial_number("7".into());
        head.enabled(1);
        let mut sent = Vec::new();
        for (index, &(w, h, r)) in modes.iter().enumerate() {
            let Ok(mode) =
                client.create_resource::<ZwlrOutputModeV1, (), Fake>(dh, head.version(), ())
            else {
                return;
            };
            head.mode(&mode);
            mode.size(w, h);
            mode.refresh(r);
            if index == 0 {
                mode.preferred();
                head.current_mode(&mode);
            }
            sent.push((mode, (w, h, r)));
        }
        head.position(x, y);
        head.transform(wl_output::Transform::Normal);
        head.scale(scale);
        if sync {
            head.adaptive_sync(AdaptiveSyncState::Enabled);
        }
        state.heads.push((head, name.to_owned(), sent));
    }
    manager.done(7);
}

impl GlobalDispatch<ZwlrOutputManagerV1, ()> for Fake {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let manager = init.init(resource, ());
        announce(state, dh, client, &manager);
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for Fake {
    fn request(
        _: &mut Self,
        _: &Client,
        manager: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                let configuration = init.init(id, ());
                // A serial the fake never sent is stale.
                if serial != 7 {
                    configuration.cancelled();
                }
            }
            zwlr_output_manager_v1::Request::Stop => manager.finished(),
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputHeadV1, ()> for Fake {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrOutputHeadV1,
        _: <ZwlrOutputHeadV1 as Resource>::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputModeV1, ()> for Fake {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwlrOutputModeV1,
        _: <ZwlrOutputModeV1 as Resource>::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for Fake {
    fn request(
        state: &mut Self,
        _: &Client,
        configuration: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_output_configuration_v1::Request;
        let name = |head: &ZwlrOutputHeadV1, state: &Fake| {
            state
                .heads
                .iter()
                .find(|(h, _, _)| h == head)
                .map_or(String::new(), |(_, name, _)| name.clone())
        };
        match request {
            Request::EnableHead { id, head } => {
                let resource = init.init(id, ());
                state.asking.push(Asked {
                    head: name(&head, state),
                    enabled: true,
                    ..Asked::default()
                });
                state.configuring.push((resource, state.asking.len() - 1));
            }
            Request::DisableHead { head } => state.asking.push(Asked {
                head: name(&head, state),
                ..Asked::default()
            }),
            Request::Apply => {
                let asked = std::mem::take(&mut state.asking);
                state.configuring.clear();
                state.applied.lock().expect("applied").push(asked);
                match state.answer {
                    Answer::Succeed => configuration.succeeded(),
                    Answer::Fail => configuration.failed(),
                    Answer::Cancel => configuration.cancelled(),
                    Answer::Silent => {}
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for Fake {
    fn request(
        state: &mut Self,
        _: &Client,
        resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        use zwlr_output_configuration_head_v1::Request;
        let Some(&(_, index)) = state.configuring.iter().find(|(r, _)| r == resource) else {
            return;
        };
        let modes: Vec<(ZwlrOutputModeV1, (i32, i32, i32))> = state
            .heads
            .iter()
            .flat_map(|(_, _, modes)| modes.clone())
            .collect();
        let Some(asked) = state.asking.get_mut(index) else {
            return;
        };
        match request {
            Request::SetMode { mode } => {
                asked.mode = modes
                    .iter()
                    .find(|(m, _)| *m == mode)
                    .map(|(_, size)| *size)
            }
            Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                asked.mode = Some((width, height, refresh));
                asked.custom = true;
            }
            Request::SetPosition { x, y } => asked.position = Some((x, y)),
            Request::SetScale { scale } => asked.scale = Some(scale),
            Request::SetTransform { transform } => asked.transform = Some(transform.into()),
            Request::SetAdaptiveSync { state } => {
                asked.adaptive_sync =
                    Some(state.into_result().ok() == Some(AdaptiveSyncState::Enabled))
            }
            _ => {}
        }
    }
}

/// A fake compositor on its own thread, until it is dropped.
struct Server {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    applied: Arc<Mutex<Vec<Vec<Asked>>>>,
}

impl Server {
    fn start(answer: Answer, with_global: bool) -> (Server, UnixStream) {
        let (ours, theirs) = UnixStream::pair().expect("a socket pair");
        let stop = Arc::new(AtomicBool::new(false));
        let applied = Arc::new(Mutex::new(Vec::new()));
        let (stopping, recorded) = (stop.clone(), applied.clone());
        let thread = std::thread::spawn(move || {
            let mut display: Display<Fake> = Display::new().expect("a display");
            let mut dh = display.handle();
            if with_global {
                dh.create_global::<Fake, ZwlrOutputManagerV1, ()>(4, ());
            }
            dh.insert_client(ours, Arc::new(NoData))
                .expect("the client");
            let mut fake = Fake {
                answer,
                applied: recorded,
                heads: Vec::new(),
                asking: Vec::new(),
                configuring: Vec::new(),
            };
            let deadline = Instant::now() + Duration::from_secs(30);
            while !stopping.load(Ordering::SeqCst) && Instant::now() < deadline {
                if display.dispatch_clients(&mut fake).is_err() {
                    break;
                }
                let _flushed = display.flush_clients();
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        (
            Server {
                stop,
                thread: Some(thread),
                applied,
            },
            theirs,
        )
    }

    fn applied(&self) -> Vec<Vec<Asked>> {
        self.applied.lock().expect("applied").clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _joined = thread.join();
        }
    }
}

/// Every property of each head, its modes and the manager's serial; no global is no panic.
#[test]
fn list_heads() {
    let (_server, socket) = Server::start(Answer::Succeed, true);
    let outputs = Outputs::connect_to(socket).expect("connected");
    assert_eq!(outputs.serial(), Some(7));
    let heads = outputs.list();
    assert_eq!(heads.len(), 2);
    let panel = &heads[0];
    assert_eq!(
        (
            panel.name.as_str(),
            panel.make.as_str(),
            panel.model.as_str(),
            panel.serial.as_str()
        ),
        ("eDP-1", "DEL", "U2720Q", "7")
    );
    assert!(panel.enabled);
    assert_eq!(panel.scale, 1.25);
    assert_eq!(panel.transform, Transform::Normal);
    assert_eq!(panel.adaptive_sync, None, "not reported");
    let monitor = &heads[1];
    assert_eq!(monitor.modes.len(), 2);
    assert!(monitor.modes[0].preferred && !monitor.modes[1].preferred);
    assert_eq!(
        monitor.mode().map(|m| (m.width, m.height, m.refresh)),
        Some((3840, 2160, 60_000))
    );
    assert_eq!((monitor.x, monitor.y), (1536, 0));
    assert_eq!(monitor.adaptive_sync, Some(true));

    let (_server, socket) = Server::start(Answer::Succeed, false);
    assert!(matches!(
        Outputs::connect_to(socket),
        Err(Error::Unavailable(_))
    ));
}

/// Every head is named, enabled or disabled; each answer comes back as such, and a
/// configuration that leaves a head out is refused before anything is sent.
#[test]
fn apply_results() {
    for (answer, outcome) in [
        (Answer::Succeed, Outcome::Applied),
        (Answer::Fail, Outcome::Failed),
        (Answer::Cancel, Outcome::Cancelled),
    ] {
        let (server, socket) = Server::start(answer, true);
        let mut outputs = Outputs::connect_to(socket).expect("connected");
        let mut configuration = Configuration::of(outputs.list());
        let monitor = configuration.head_mut("HDMI-A-1").expect("the monitor");
        monitor.mode = Some((1920, 1080, 50_000));
        monitor.x = 1920;
        monitor.adaptive_sync = Some(false);
        configuration.head_mut("eDP-1").expect("the panel").enabled = false;
        assert_eq!(outputs.apply(&configuration).expect("answered"), outcome);
        let applied = server.applied();
        let [sent] = applied.as_slice() else {
            panic!("one configuration: {applied:?}");
        };
        assert_eq!(sent.len(), 2, "every head named");
        assert_eq!(
            sent[0],
            Asked {
                head: "eDP-1".into(),
                ..Asked::default()
            }
        );
        assert_eq!(
            sent[1],
            Asked {
                head: "HDMI-A-1".into(),
                enabled: true,
                mode: Some((1920, 1080, 50_000)),
                custom: false,
                position: Some((1920, 0)),
                scale: Some(1.0),
                transform: Some(0),
                adaptive_sync: Some(false),
            }
        );
    }

    let (server, socket) = Server::start(Answer::Succeed, true);
    let mut outputs = Outputs::connect_to(socket).expect("connected");
    let mut partial = Configuration::of(outputs.list());
    partial.heads.pop();
    assert!(matches!(
        outputs.apply(&partial),
        Err(Error::InvalidArgument(_))
    ));
    let mut twice = Configuration::of(outputs.list());
    twice.heads[1].name = "eDP-1".into();
    assert!(matches!(
        outputs.apply(&twice),
        Err(Error::InvalidArgument(_))
    ));
    // A mode the head does not list goes as a custom mode, which the compositor judges.
    let mut custom = Configuration::of(outputs.list());
    custom.heads[0].mode = Some((1920, 1200, 0));
    assert_eq!(outputs.apply(&custom).expect("answered"), Outcome::Applied);
    let applied = server.applied();
    assert_eq!(applied.len(), 1, "the refused ones sent nothing");
    assert!(applied[0][0].custom);
}

/// A compositor that does not answer ends the wait in time: the connection fails, and an apply,
/// sent all the same, is told as unanswered and closes the connection.
#[test]
fn a_silent_compositor_ends_the_wait_in_time() {
    let soon = |started: Instant| assert!(started.elapsed() < Duration::from_secs(10));

    let (server, socket) = Server::start(Answer::Silent, true);
    let mut outputs = Outputs::connect_to(socket).expect("connected");
    let configuration = Configuration::of(outputs.list());
    let started = Instant::now();
    let outcome = outputs.apply(&configuration);
    soon(started);
    assert!(matches!(outcome, Ok(Outcome::Unanswered)), "{outcome:?}");
    assert_eq!(server.applied().len(), 1, "sent");
    assert!(outputs.dispatch().is_err(), "the connection is over");

    let (silent, socket) = UnixStream::pair().expect("a socket pair");
    let closes = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(12));
        drop(silent);
    });
    let started = Instant::now();
    let error = Outputs::connect_to(socket).err();
    soon(started);
    assert!(
        matches!(&error, Some(Error::Connection(said)) if said.contains("did not answer")),
        "{error:?}"
    );
    drop(closes);
}

/// The text keeps every value, for one to four heads, a disabled head and adaptive sync, and
/// anything else is no configuration.
#[test]
fn configuration_text() {
    let transforms = [
        Transform::Normal,
        Transform::Rotate90,
        Transform::Flipped180,
        Transform::Rotate270,
    ];
    for count in 1..=4usize {
        for seed in 0..32i32 {
            let heads = (0..count)
                .map(|n| {
                    let n32 = i32::try_from(n).expect("small");
                    HeadConfig {
                        name: format!("DP-{n}\t\"{seed}\"\n"),
                        enabled: (seed + n32) % 3 != 0,
                        mode: ((seed + n32) % 4 != 0).then_some((
                            640 + seed * 7,
                            480 + n32,
                            59_940 * (seed % 2),
                        )),
                        x: -(1 << 24) + seed * 1013,
                        y: (1 << 24) - n32,
                        scale: 1.0 + f64::from(seed) / 8.0,
                        transform: transforms[(n + usize::try_from(seed).expect("small")) % 4],
                        adaptive_sync: [None, Some(true), Some(false)]
                            [usize::try_from(seed).expect("small") % 3],
                    }
                })
                .collect();
            let configuration = Configuration { heads };
            let text = configuration.text();
            assert!(!text.contains('\n'), "one line: {text}");
            assert_eq!(Configuration::parse(&text), Some(configuration));
        }
    }
    for torn in [
        "",
        "{}",
        "[{\"name\":\"a\"}]",
        "[{\"name\":\"a\",\"enabled\":true,\"mode\":null,\"position\":[0,0],\"scale\":1.0,\"transform\":9,\"adaptive-sync\":null}]",
        "[{\"name\":\"a\",\"enabled\":true,\"mode\":[1,2,4294967296],\"position\":[0,0],\"scale\":1.0,\"transform\":0,\"adaptive-sync\":null}]",
    ] {
        assert_eq!(Configuration::parse(torn), None, "{torn}");
    }
    for (scale, taken) in [
        ("0.5", true),
        ("0.0", false),
        ("-0.0", false),
        ("-1.0", false),
    ] {
        let text = format!(
            "[{{\"name\":\"a\",\"enabled\":true,\"mode\":null,\"position\":[0,0],\"scale\":{scale},\"transform\":0,\"adaptive-sync\":null}}]"
        );
        assert_eq!(Configuration::parse(&text).is_some(), taken, "{text}");
    }
}
