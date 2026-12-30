//! The panel from the state of the models, driven the way the person drives it (ST7): the
//! widgets are Sal's, so no display is needed. Each test runs on a main context of its own,
//! where the models' bridge and the rfkill stream run.

use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use athanor_control_center::rfkill::{self, Event as RfkillEvent};
use athanor_sal::{Key, PointerButton, Rgba, Theme};
use athanor_services::audio::Device as Sink;
use athanor_services::battery::{Backlight, Battery, Charge, Profiles};
use athanor_services::media::{MediaCommand, Player, Track};
use athanor_services::network::Wifi;
use gio::prelude::SettingsExt;
use tokio::sync::{mpsc, watch};

use super::*;

pub(crate) struct Rig {
    services: Services,
    network: watch::Sender<Option<NetworkState>>,
    network_commands: mpsc::UnboundedReceiver<NetworkCommand>,
    bluetooth: watch::Sender<Option<BluetoothState>>,
    bluetooth_commands: mpsc::UnboundedReceiver<BluetoothCommand>,
    audio: watch::Sender<AudioState>,
    audio_commands: mpsc::UnboundedReceiver<AudioCommand>,
    battery: watch::Sender<BatteryState>,
    battery_commands: mpsc::UnboundedReceiver<BatteryCommand>,
    media: watch::Sender<MediaState>,
    media_commands: mpsc::UnboundedReceiver<MediaCommand>,
}

fn rig() -> Rig {
    let (battery, battery_rx) = watch::channel(BatteryState::default());
    let (battery_tx, battery_commands) = mpsc::unbounded_channel();
    let (network, network_rx) = watch::channel(None);
    let (network_tx, network_commands) = mpsc::unbounded_channel();
    let (bluetooth, bluetooth_rx) = watch::channel(None);
    let (bluetooth_tx, bluetooth_commands) = mpsc::unbounded_channel();
    let (audio, audio_rx) = watch::channel(AudioState::default());
    let (audio_tx, audio_commands) = mpsc::unbounded_channel();
    let (media, media_rx) = watch::channel(MediaState::default());
    let (media_tx, media_commands) = mpsc::unbounded_channel();
    Rig {
        services: Services {
            battery: (battery_rx, battery_tx),
            network: (network_rx, network_tx),
            bluetooth: (bluetooth_rx, bluetooth_tx),
            audio: (audio_rx, audio_tx),
            media: (media_rx, media_tx),
            backlight_root: PathBuf::from("/nonexistent"),
        },
        network,
        network_commands,
        bluetooth,
        bluetooth_commands,
        audio,
        audio_commands,
        battery,
        battery_commands,
        media,
        media_commands,
    }
}

/// Runs `test` with a main context of its own as the thread's default, as the tests run on
/// threads of their own.
pub(crate) fn on_context(test: impl FnOnce(&glib::MainContext)) {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| test(&context))
        .expect("a new context is free to own");
}

/// Lets the models' bridge and the rfkill stream run until they wait.
pub(crate) fn settle(context: &glib::MainContext) {
    for _ in 0..50 {
        while context.iteration(false) {}
    }
}

/// The view built in a new `Ui`, as the surface builds it.
fn view(panel: &mut Panel, icons: &mut Icons) -> Ui {
    let mut ui = Ui::new("Control center", Theme::default(), false);
    let content = ui.add(Ui::ROOT, Kind::Group("Control center".into()));
    panel.build(&mut ui, content, icons, Rgba([0, 0, 0, 255]), None);
    ui
}

/// Every widget of `ui` that is shown, in reading order.
pub(crate) fn shown(ui: &Ui) -> Vec<WidgetId> {
    let mut found = Vec::new();
    let mut stack = vec![Ui::ROOT];
    while let Some(id) = stack.pop() {
        if !ui.is_visible(id) {
            continue;
        }
        found.push(id);
        stack.extend(ui.widget(id).children.iter().rev());
    }
    found
}

/// The text a widget shows or is named by.
pub(crate) fn text(ui: &Ui, id: WidgetId) -> Option<&str> {
    if let Some(name) = ui.accessible_name(id) {
        return Some(name);
    }
    match &ui.widget(id).kind {
        Kind::Label(t) | Kind::Button(t) | Kind::Group(t) => Some(t),
        Kind::Tile(tile) => Some(&tile.title),
        Kind::IconButton { label, .. } => Some(label),
        Kind::IconToggle(toggle) => Some(&toggle.label),
        Kind::Image { description, .. } => Some(description),
        _ => None,
    }
}

/// Shows the view's note that an action did not complete, as a failure does.
pub(crate) fn show_failure(ui: &mut Ui) {
    let said = tr("The action did not complete.");
    let mut stack = vec![Ui::ROOT];
    while let Some(id) = stack.pop() {
        if text(ui, id) == Some(&said) {
            return ui.set_visible(id, true);
        }
        stack.extend(&ui.widget(id).children);
    }
    panic!("the view has no note of a failure");
}

fn says(ui: &Ui, wanted: &str) -> bool {
    shown(ui).into_iter().any(|id| text(ui, id) == Some(wanted))
}

/// The shown widget named `wanted`.
fn named(ui: &Ui, wanted: &str) -> WidgetId {
    shown(ui)
        .into_iter()
        .find(|&id| text(ui, id) == Some(wanted))
        .unwrap_or_else(|| panic!("nothing shown is named {wanted:?}"))
}

/// What the person's activation of `id` makes the panel do.
fn press(panel: &mut Panel, ui: &mut Ui, id: WidgetId) -> Action {
    let event = ui.activate(id).expect("the widget takes the activation");
    panel.event(ui, &event)
}

fn wifi_state() -> NetworkState {
    NetworkState {
        wired: None,
        wifi: Some(Wifi {
            device: "/wlan".to_owned(),
            enabled: true,
            networks: Vec::new(),
        }),
        vpns: Vec::new(),
        airplane: false,
        hardware_blocked: false,
        refused: 0,
    }
}

fn bluetooth_state() -> BluetoothState {
    BluetoothState {
        adapter: "/hci0".to_owned(),
        powered: true,
        discovering: false,
        pairable: false,
        discoverable: false,
        paired: Vec::new(),
        nearby: Vec::new(),
        refused: 0,
    }
}

fn sink(name: &str, percent: f64) -> Sink {
    Sink {
        name: name.to_owned(),
        label: name.to_owned(),
        percent,
        muted: false,
        balance: Some(0.0),
        card: None,
    }
}

fn audio_state() -> AudioState {
    AudioState {
        outputs: vec![sink("speakers", 40.0)],
        inputs: vec![sink("mic", 70.0)],
        default_output: Some("speakers".to_owned()),
        default_input: Some("mic".to_owned()),
        ..AudioState::default()
    }
}

fn battery_state() -> BatteryState {
    BatteryState {
        battery: Some(Battery {
            percent: 80.0,
            charge: Charge::Discharging,
            seconds: Some(7200),
        }),
        profiles: Some(Profiles {
            offered: vec!["power-saver", "balanced", "performance"],
            active: "balanced".to_owned(),
        }),
        backlight: Some(Backlight {
            name: "intel".to_owned(),
            max: 100,
            level: 50,
        }),
        refused: 0,
        ..Default::default()
    }
}

fn player() -> Player {
    Player {
        bus_name: "org.mpris.MediaPlayer2.one".to_owned(),
        identity: "One".to_owned(),
        track: Some(Track {
            title: "A song".to_owned(),
            artist: Some("An artist".to_owned()),
        }),
        playing: true,
        can_next: true,
        can_previous: true,
        can_seek: true,
        position_us: Some(10_000_000),
        length_us: Some(200_000_000),
        // Not an image: the cover cannot be decoded and the player's icon stands in.
        art: Some(athanor_services::media::Art::Data(Arc::from(
            &b"not a picture"[..],
        ))),
    }
}

/// A regular file standing for /dev/rfkill: it holds the radios the kernel announced, and
/// takes what the tile writes. Each call has a file of its own, as the tests run at once.
fn fake_rfkill(radios: usize) -> (Rc<Rfkill>, PathBuf) {
    thread_local!(static NEXT: Cell<u32> = const { Cell::new(0) });
    let n = NEXT.with(|next| next.replace(next.get() + 1));
    let thread = format!("{:?}", std::thread::current().id())
        .replace(|c: char| !c.is_ascii_alphanumeric(), "");
    let name = format!("athanor-rfkill-{}-{thread}-{n}", std::process::id());
    let path = std::env::temp_dir().join(name);
    let add = |idx| RfkillEvent {
        idx,
        kind: 1,
        op: rfkill::OP_ADD,
        soft: false,
        hard: false,
    };
    let events: Vec<u8> = (0..radios as u32)
        .flat_map(|idx| add(idx).encode())
        .collect();
    std::fs::write(&path, events).expect("the fake rfkill is written");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .expect("the fake rfkill opens");
    (Rfkill::new(file), path)
}

#[test]
fn the_tiles_follow_their_models_and_send_the_persons_presses() {
    on_context(|context| {
        let mut rig = rig();
        let (rfkill, path) = fake_rfkill(1);
        let mut icons = Icons::new(Theme::default().text);
        let mut panel = Panel::new(Some(rig.services.clone()), Some(rfkill), false, false);
        settle(context);
        let mut ui = view(&mut panel, &mut icons);

        // A model that has not answered builds nothing for it (BR3).
        assert!(!says(&ui, "Wi-Fi"));
        assert!(!says(&ui, "Bluetooth"));
        assert!(!says(&ui, "Power mode"));
        // Dark mode and airplane mode do not depend on a model.
        assert!(says(&ui, "Dark mode"));
        assert!(says(&ui, "Airplane mode"));

        rig.network.send(Some(wifi_state())).unwrap();
        rig.bluetooth.send(Some(bluetooth_state())).unwrap();
        rig.audio.send(audio_state()).unwrap();
        rig.battery.send(battery_state()).unwrap();
        settle(context);
        assert_eq!(
            panel.turn(&mut ui, &mut icons),
            Action::Rebuild,
            "new tiles"
        );
        let mut ui = view(&mut panel, &mut icons);
        assert!(says(&ui, "Wi-Fi") && says(&ui, "Bluetooth") && says(&ui, "Power mode"));
        assert!(says(&ui, "80%"), "the battery level is in the footer");
        assert_eq!(panel.turn(&mut ui, &mut icons), Action::Done, "nothing new");
        assert_eq!(
            panel.first(),
            Some(named(&ui, "Wi-Fi")),
            "the keyboard starts on it"
        );

        // A tile is a toggle that follows the press, and sends it.
        let wifi = named(&ui, "Wi-Fi");
        assert!(ui.is_active(wifi));
        assert_eq!(press(&mut panel, &mut ui, wifi), Action::Done);
        assert!(!ui.is_active(wifi), "the pressed state follows the press");
        assert!(matches!(
            rig.network_commands.try_recv(),
            Ok(NetworkCommand::Wireless(false))
        ));
        // The panel registers no agent for BlueZ, and sends no other command.
        assert!(
            rig.network_commands.try_recv().is_err(),
            "no other network command"
        );
        assert!(
            rig.bluetooth_commands.try_recv().is_err(),
            "no agent for BlueZ"
        );
        let bluetooth = named(&ui, "Bluetooth");
        press(&mut panel, &mut ui, bluetooth);
        assert!(matches!(
            rig.bluetooth_commands.try_recv(),
            Ok(BluetoothCommand::Power(false))
        ));

        // The power-mode tile steps to the next profile the service offers, and shows the
        // profile the service reports until it reports another.
        let profile = named(&ui, "Power mode");
        press(&mut panel, &mut ui, profile);
        assert!(
            matches!(rig.battery_commands.try_recv(), Ok(BatteryCommand::SetProfile(p)) if p == "performance")
        );
        assert!(!ui.is_active(profile));

        // Airplane mode writes struct rfkill_event of RFKILL_OP_CHANGE_ALL.
        let airplane = named(&ui, "Airplane mode");
        press(&mut panel, &mut ui, airplane);
        let mut written = Vec::new();
        std::fs::File::open(&path)
            .unwrap()
            .read_to_end(&mut written)
            .unwrap();
        assert_eq!(written[8..], rfkill::block_all(true).encode());
        std::fs::remove_file(&path).ok();

        // Dark mode is the surface's to apply.
        let dark = named(&ui, "Dark mode");
        assert_eq!(press(&mut panel, &mut ui, dark), Action::SetDark(true));

        // The sliders send the person's change in whole percents, to the device in use.
        let ids = panel.ids.as_ref().expect("the panel is built");
        let (output, input, brightness) = (
            ids.output.as_ref().expect("an output slider"),
            ids.input.as_ref().expect("an input slider"),
            ids.brightness.as_ref().expect("a brightness slider"),
        );
        let (output, mute, input, brightness) = (
            output.slider,
            output.mute.expect("a mute toggle"),
            input.slider,
            brightness.slider,
        );
        assert_eq!(ui.value(output), Some(40.0), "the model's state is drawn");
        assert_eq!(ui.value(input), Some(70.0));
        assert_eq!(ui.value(brightness), Some(50.0));
        let event = ui.set_value(output, 55.0).expect("the slider moves");
        panel.event(&mut ui, &event);
        assert!(matches!(
            rig.audio_commands.try_recv(),
            Ok(AudioCommand::Volume {
                sink: true,
                percent: 55,
                ..
            })
        ));
        // Above 100 % only with CC5's opt-in, which the slider follows.
        for (amplified, percent) in [(false, 100), (true, 140), (false, 100)] {
            rig.audio.send_replace(AudioState {
                amplified,
                ..audio_state()
            });
            settle(context);
            panel.turn(&mut ui, &mut icons);
            assert_eq!(ui.value(output), Some(40.0));
            let event = ui.set_value(output, 140.0).expect("the slider moves");
            panel.event(&mut ui, &event);
            assert_eq!(
                rig.audio_commands.try_recv(),
                Ok(AudioCommand::Volume {
                    sink: true,
                    name: "speakers".to_owned(),
                    percent,
                }),
                "amplified {amplified}"
            );
        }
        press(&mut panel, &mut ui, mute);
        assert!(matches!(
            rig.audio_commands.try_recv(),
            Ok(AudioCommand::Mute {
                sink: true,
                on: true,
                ..
            })
        ));
        let event = ui.set_value(brightness, 30.0).expect("the slider moves");
        panel.event(&mut ui, &event);
        assert!(matches!(
            rig.battery_commands.try_recv(),
            Ok(BatteryCommand::SetBrightness { raw: 30, .. })
        ));

        // Everything the person can use is reached with Tab.
        let usable: Vec<WidgetId> = shown(&ui)
            .into_iter()
            .filter(|&id| {
                matches!(
                    ui.widget(id).kind,
                    Kind::Tile(_) | Kind::IconButton { .. } | Kind::IconToggle(_) | Kind::Slider(_)
                )
            })
            .collect();
        let mut reached = Vec::new();
        ui.set_focus(None);
        for _ in 0..2 * usable.len() + 2 {
            ui.key(Key::Tab);
            reached.extend(ui.focus());
        }
        for id in &usable {
            assert!(
                reached.contains(id),
                "Tab does not reach {:?}",
                text(&ui, *id)
            );
        }

        // An arrow opens the tile's page; Back returns to the panel.
        let arrow = named(&ui, "Open the Wi-Fi page");
        assert_eq!(press(&mut panel, &mut ui, arrow), Action::Rebuild);
        assert_eq!(panel.view, View::Page(Page::Network));
        let mut ui = view(&mut panel, &mut icons);
        let back = named(&ui, "Back");
        assert_eq!(panel.first(), Some(back), "the keyboard starts on Back");
        assert_eq!(press(&mut panel, &mut ui, back), Action::Rebuild);
        assert_eq!(panel.view, View::Panel);
        let mut ui = view(&mut panel, &mut icons);
        let sound = named(&ui, "Open the Sound page");
        assert_eq!(press(&mut panel, &mut ui, sound), Action::Rebuild);
        assert_eq!(panel.view, View::Page(Page::Audio));
        panel.show(None);
        let mut ui = view(&mut panel, &mut icons);

        // The Bluetooth page does not pair yet: with a device nearby and a discovery running, it
        // offers no "Nearby devices", asks BlueZ for no discovery, and so has nothing to pair.
        rig.bluetooth
            .send(Some(BluetoothState {
                powered: true,
                discovering: true,
                nearby: vec![athanor_services::bluetooth::Device {
                    path: "/dev9".to_owned(),
                    label: "Unpaired speaker".to_owned(),
                    icon: "audio-headset-symbolic",
                    paired: false,
                    connected: false,
                }],
                ..bluetooth_state()
            }))
            .unwrap();
        settle(context);
        panel.turn(&mut ui, &mut icons);
        let arrow = named(&ui, "Open the Bluetooth page");
        assert_eq!(press(&mut panel, &mut ui, arrow), Action::Rebuild);
        let mut ui = view(&mut panel, &mut icons);
        panel.turn(&mut ui, &mut icons);
        assert!(!says(&ui, "Nearby devices") && !says(&ui, "Unpaired speaker"));
        assert!(!says(&ui, "Pair"), "no pairing entry");
        while let Ok(command) = rig.bluetooth_commands.try_recv() {
            assert!(!matches!(
                command,
                BluetoothCommand::Discovery(_) | BluetoothCommand::Pair(_)
            ));
        }
        panel.closed(&mut ui);

        // The footer's Settings button opens Settings, and is named for it.
        panel.show(None);
        let mut ui = view(&mut panel, &mut icons);
        let settings = named(&ui, "Settings");
        assert_eq!(ui.tooltip(settings), Some("Settings"));
        assert_eq!(press(&mut panel, &mut ui, settings), Action::OpenSettings);
    });
}

#[test]
fn the_media_section_and_the_airplane_tile_need_what_they_show() {
    on_context(|context| {
        let mut rig = rig();
        let mut icons = Icons::new(Theme::default().text);
        let mut panel = Panel::new(Some(rig.services.clone()), None, false, false);
        settle(context);
        let mut ui = view(&mut panel, &mut icons);
        assert!(!says(&ui, "A song"), "no player, no media section");
        assert!(
            !says(&ui, "Airplane mode"),
            "no /dev/rfkill, no airplane tile"
        );
        // A device that reports no radio is no airplane tile either.
        let (empty, empty_path) = fake_rfkill(0);
        let mut bare = Panel::new(Some(rig.services.clone()), Some(empty), false, false);
        settle(context);
        let bare_ui = view(&mut bare, &mut icons);
        assert!(
            !says(&bare_ui, "Airplane mode"),
            "no radio, no airplane tile"
        );
        std::fs::remove_file(&empty_path).ok();

        rig.media
            .send(MediaState {
                players: vec![player()],
                current: Some(0),
                refused: 0,
                settled: true,
            })
            .unwrap();
        settle(context);
        assert_eq!(
            panel.turn(&mut ui, &mut icons),
            Action::Done,
            "the same tiles"
        );
        assert!(says(&ui, "A song") && says(&ui, "An artist"));
        // A cover that cannot be decoded is the icon, not a hole.
        assert!(says(&ui, "Cover"));
        let previous = named(&ui, "Previous track");
        let pause = named(&ui, "Pause");
        let next = named(&ui, "Next track");
        assert_eq!(press(&mut panel, &mut ui, pause), Action::Done);
        press(&mut panel, &mut ui, next);
        press(&mut panel, &mut ui, previous);
        assert!(matches!(
            rig.media_commands.try_recv(),
            Ok(MediaCommand::PlayPause)
        ));
        assert!(matches!(
            rig.media_commands.try_recv(),
            Ok(MediaCommand::Next)
        ));
        assert!(matches!(
            rig.media_commands.try_recv(),
            Ok(MediaCommand::Previous)
        ));

        // What a player controls cannot panic the panel: a negative length, a position at the end
        // of the integers, a seek to the far ends.
        let mut hostile = player();
        hostile.length_us = Some(-5);
        hostile.position_us = Some(i64::MAX);
        rig.media
            .send(MediaState {
                players: vec![hostile],
                current: Some(0),
                refused: 0,
                settled: true,
            })
            .unwrap();
        settle(context);
        panel.turn(&mut ui, &mut icons);
        panel.media.seek_to(1e30);
        panel.media.seek_to(-1e30);
        panel.tick(&mut ui);
    });
}

/// The next track, and a battery that loses a percent, change the texts beside buttons that stay
/// the same. `Ui::carry` passes the focus by the same match as the accessible objects.
#[test]
fn another_track_and_level_leave_the_buttons_beside_them_the_same() {
    on_context(|context| {
        let rig = rig();
        let mut icons = Icons::new(Theme::default().text);
        let mut panel = Panel::new(Some(rig.services.clone()), None, false, false);
        let mut drawn = |title: &str, percent: f64| {
            let mut state = battery_state();
            if let Some(battery) = &mut state.battery {
                battery.percent = percent;
            }
            rig.battery.send(state).unwrap();
            let mut player = player();
            player.track = Some(Track {
                title: title.to_owned(),
                artist: Some(format!("The artist of {title}")),
            });
            rig.media
                .send(MediaState {
                    players: vec![player],
                    current: Some(0),
                    refused: 0,
                    settled: true,
                })
                .unwrap();
            settle(context);
            let ui = view(&mut panel, &mut icons);
            assert!(says(&ui, title));
            assert!(shown(&ui)
                .into_iter()
                .any(|id| text(&ui, id).is_some_and(|text| text.contains(&percent.to_string()))));
            ui
        };
        for button in ["Previous track", "Pause", "Next track", "Settings"] {
            keeps(button, |later| {
                if later {
                    drawn("Another song", 79.0)
                } else {
                    drawn("A song", 80.0)
                }
            });
        }
    });
}

/// The view drawn again in place of `before`, as `Shell::replace_ui` puts it there.
fn redrawn(before: &Ui, mut after: Ui) -> Ui {
    after.carry(before);
    after
}

/// That the focus, a held Space and a press begun on the control `name` of `build(false)` end on
/// it in `build(true)`, the same view drawn again, and on no other.
fn keeps(name: &str, mut build: impl FnMut(bool) -> Ui) {
    let acted = |event: &Option<Event>, ui: &Ui| match event {
        Some(Event::Clicked(id) | Event::Toggled(id)) => *id == named(ui, name),
        _ => false,
    };
    let space = Key::Text(" ".into());
    let mut before = build(false);
    before.set_focus(Some(named(&before, name)));
    assert_eq!(before.key(space.clone()), None);
    let mut after = redrawn(&before, build(true));
    let focus = after.focus().and_then(|id| text(&after, id));
    assert_eq!(focus, Some(name), "the focus");
    let event = after.release_key(space);
    assert!(acted(&event, &after), "the Space held on {name}: {event:?}");

    for stays in [true, false] {
        let mut before = build(false);
        let at = before.widget(named(&before, name)).rect;
        let was = (at.x + at.w / 2.0, at.y + at.h / 2.0);
        before.pointer_press(was.0, was.1, PointerButton::Primary);
        let mut after = redrawn(&before, build(true));
        let now = after.widget(named(&after, name)).rect;
        let (x, y) = if stays {
            was
        } else {
            (now.x + now.w / 2.0, now.y + now.h / 2.0)
        };
        let over = (now.x..now.x + now.w).contains(&x) && (now.y..now.y + now.h).contains(&y);
        let event = after.pointer_release(x, y, PointerButton::Primary);
        assert_eq!(
            acted(&event, &after),
            over,
            "the press on {name}: {event:?}"
        );
        assert!(over || event.is_none(), "another control acted: {event:?}");
    }
}

/// A Wi-Fi adapter plugged in while the panel is open: its tile comes first, and every control
/// after it moves.
#[test]
fn a_tile_that_comes_leaves_what_the_person_began_on_the_other_controls() {
    on_context(|context| {
        let rig = rig();
        let mut icons = Icons::new(Theme::default().text);
        let mut panel = Panel::new(Some(rig.services.clone()), None, false, false);
        rig.bluetooth.send(Some(bluetooth_state())).unwrap();
        rig.audio.send(audio_state()).unwrap();
        for control in [
            "Dark mode",
            "Bluetooth",
            "Open the Bluetooth page",
            "Mute output",
            "Mute microphone",
            "Open the Sound page",
            "Settings",
        ] {
            keeps(control, |later| {
                rig.network.send(later.then(wifi_state)).unwrap();
                settle(context);
                let ui = view(&mut panel, &mut icons);
                assert_eq!(says(&ui, "Wi-Fi"), later);
                ui
            });
        }
    });
}

/// A page is not the panel drawn again: nothing begun on the arrow reaches it.
#[test]
fn a_page_takes_nothing_from_the_panel_it_replaces() {
    on_context(|context| {
        let rig = rig();
        let mut icons = Icons::new(Theme::default().text);
        let mut panel = Panel::new(Some(rig.services.clone()), None, false, false);
        rig.bluetooth.send(Some(bluetooth_state())).unwrap();
        settle(context);
        let mut before = view(&mut panel, &mut icons);
        before.set_focus(Some(named(&before, "Bluetooth")));
        assert_eq!(before.key(Key::Text(" ".into())), None);
        panel.show(Some(Page::Bluetooth));
        let mut after = redrawn(&before, view(&mut panel, &mut icons));
        assert_eq!(after.focus(), Some(named(&after, "Back")));
        assert_eq!(after.release_key(Key::Text(" ".into())), None);
    });
}

#[test]
fn asking_for_the_panel_leaves_the_page_on_screen() {
    let mut panel = Panel::new(None, None, false, false);
    assert!(panel.shows(None) && !panel.shows(Some(Page::Network)));
    panel.show(Some(Page::Network));
    assert!(panel.shows(Some(Page::Network)));
    assert!(!panel.shows(Some(Page::Audio)));
    assert!(!panel.shows(None), "the panel is not what is on screen");
}

/// The kernel announces a radio that comes after the start, as a USB adapter, and one that
/// leaves.
#[test]
fn a_radio_that_comes_later_brings_its_airplane_tile() {
    on_context(|context| {
        let (ours, mut kernel) = UnixStream::pair().expect("a socket pair");
        ours.set_nonblocking(true).expect("non-blocking");
        let device = Rfkill::new(File::from(OwnedFd::from(ours)));
        let mut icons = Icons::new(Theme::default().text);
        let mut panel = Panel::new(None, Some(device.clone()), false, false);
        settle(context);
        let mut ui = view(&mut panel, &mut icons);
        assert!(!says(&ui, "Airplane mode"), "no radio, no tile");
        for (op, comes) in [(rfkill::OP_ADD, true), (rfkill::OP_DEL, false)] {
            let event = RfkillEvent {
                idx: 0,
                kind: 1,
                op,
                soft: false,
                hard: false,
            };
            kernel.write_all(&event.encode()).expect("the event");
            settle(context);
            assert_eq!(panel.turn(&mut ui, &mut icons), Action::Rebuild);
            ui = view(&mut panel, &mut icons);
            assert_eq!(says(&ui, "Airplane mode"), comes);
        }
    });
}

/// A theme that lacks the icons leaves no hole in the grid: each tile is there with its text,
/// and its arrow.
#[test]
fn a_tile_without_its_icon_is_there_with_its_text() {
    on_context(|context| {
        let rig = rig();
        let (rfkill, path) = fake_rfkill(1);
        let mut icons = Icons::missing(Theme::default().text);
        let mut panel = Panel::new(Some(rig.services.clone()), Some(rfkill), false, false);
        rig.network.send(Some(wifi_state())).unwrap();
        rig.bluetooth.send(Some(bluetooth_state())).unwrap();
        rig.battery.send(battery_state()).unwrap();
        settle(context);
        let mut ui = view(&mut panel, &mut icons);
        for tile in [
            "Wi-Fi",
            "Bluetooth",
            "Airplane mode",
            "Dark mode",
            "Power mode",
        ] {
            assert!(says(&ui, tile), "the {tile} tile");
        }
        for page in ["Wi-Fi", "Bluetooth", "Power mode"] {
            let arrow = named(&ui, &format!("Open the {page} page"));
            assert_eq!(press(&mut panel, &mut ui, arrow), Action::Rebuild);
            panel.show(None);
            ui = view(&mut panel, &mut icons);
        }
        std::fs::remove_file(&path).ok();
    });
}

const FAILED: &str = "The action did not complete.";

/// Presses the tile `name`, whose action is refused: the tile goes back to `on`, and the panel
/// says so until it leaves the screen.
fn refused(panel: &mut Panel, icons: &mut Icons, name: &str, on: bool) {
    let mut ui = view(panel, icons);
    assert!(!says(&ui, FAILED));
    let tile = named(&ui, name);
    assert_eq!(ui.is_active(tile), on);
    press(panel, &mut ui, tile);
    assert_eq!(panel.turn(&mut ui, icons), Action::Done);
    assert_eq!(ui.is_active(tile), on, "{name} goes back");
    assert!(says(&ui, FAILED), "{name} was refused");
    let mut ui = view(panel, icons);
    assert!(says(&ui, FAILED), "the same view drawn again");
    panel.closed(&mut ui);
    assert!(!says(&ui, FAILED));
    assert!(!says(&view(panel, icons), FAILED), "the next opening");
}

#[test]
fn an_airplane_mode_the_kernel_refuses_is_said_and_put_back() {
    on_context(|_| {
        let (_, path) = fake_rfkill(1);
        // Open for reading alone: every write is refused.
        let device = Rfkill::new(File::open(&path).expect("the fake rfkill opens"));
        let mut panel = Panel::new(None, Some(device), false, false);
        let mut icons = Icons::new(Theme::default().text);
        refused(&mut panel, &mut icons, "Airplane mode", false);
        std::fs::remove_file(&path).ok();
    });
}

/// The kernel takes the write, and the radio stays off by its switch: nothing would say so.
#[test]
fn an_airplane_mode_the_hardware_switch_holds_is_said() {
    on_context(|_| {
        let (_, path) = fake_rfkill(0);
        let blocked = RfkillEvent {
            idx: 0,
            kind: 1,
            op: rfkill::OP_ADD,
            soft: false,
            hard: true,
        };
        std::fs::write(&path, blocked.encode()).expect("the fake rfkill is written");
        let file = OpenOptions::new().read(true).write(true).open(&path);
        let device = Rfkill::new(file.expect("the fake rfkill opens"));
        let mut panel = Panel::new(None, Some(device), false, false);
        let mut icons = Icons::new(Theme::default().text);
        refused(&mut panel, &mut icons, "Airplane mode", true);
        std::fs::remove_file(&path).ok();
    });
}

#[test]
fn a_night_light_that_cannot_be_written_is_said_and_put_back() {
    on_context(|_| {
        let mut panel = Panel::new(None, None, false, false);
        let settings = crate::night_light::tests::settings_over(&gio::null_settings_backend_new());
        panel.night_light = Some(night_light::Tile::over(settings));
        let mut icons = Icons::new(Theme::default().text);
        refused(&mut panel, &mut icons, "Night light", false);
    });
}

/// The output leaves with the panel on it: the next opening says nothing of the actions before,
/// and the Network page looks for networks again.
#[test]
fn a_view_that_left_with_its_output_starts_afresh() {
    on_context(|context| {
        let mut icons = Icons::new(Theme::default().text);
        let mut panel = Panel::new(None, None, false, false);
        let settings = crate::night_light::tests::settings_over(&gio::null_settings_backend_new());
        panel.night_light = Some(night_light::Tile::over(settings));
        let mut ui = view(&mut panel, &mut icons);
        let tile = named(&ui, "Night light");
        press(&mut panel, &mut ui, tile);
        assert_eq!(panel.turn(&mut ui, &mut icons), Action::Done);
        assert!(says(&ui, FAILED));
        panel.dropped();
        let mut kept = Vec::new();
        if says(&view(&mut panel, &mut icons), FAILED) {
            kept.push("the panel".to_owned());
        }

        let (mut rig, mut panel) = full(context);
        for page in Page::ALL {
            panel.show(Some(page));
            // The page asks for its models as it is built, and they answer.
            view(&mut panel, &mut icons);
            settle(context);
            let mut ui = view(&mut panel, &mut icons);
            assert!(!says(&ui, FAILED), "{page:?}");
            match page {
                Page::Network => {
                    let refused = NetworkState {
                        refused: 1,
                        ..wifi_state()
                    };
                    rig.network.send(Some(refused)).unwrap();
                }
                Page::Bluetooth => {
                    let refused = BluetoothState {
                        refused: 1,
                        ..bluetooth_state()
                    };
                    rig.bluetooth.send(Some(refused)).unwrap();
                }
                Page::Audio => {
                    let refused = AudioState {
                        refused: 1,
                        ..audio_state()
                    };
                    rig.audio.send(refused).unwrap();
                }
                Page::Battery => {
                    let refused = BatteryState {
                        refused: 1,
                        ..battery_state()
                    };
                    rig.battery.send(refused).unwrap();
                }
            }
            settle(context);
            panel.turn(&mut ui, &mut icons);
            assert!(says(&ui, FAILED), "{page:?} was refused");
            panel.dropped();
            if says(&view(&mut panel, &mut icons), FAILED) {
                kept.push(format!("{page:?}"));
            }
        }
        assert_eq!(kept, Vec::<String>::new(), "the next opening says it");
        let scans = std::iter::from_fn(|| rig.network_commands.try_recv().ok())
            .filter(|command| matches!(command, NetworkCommand::Scan))
            .count();
        assert_eq!(scans, 2, "one for each opening");
    });
}

#[test]
fn a_command_whose_model_ended_is_said_and_put_back() {
    on_context(|context| {
        let rig = rig();
        drop(rig.network_commands);
        let mut icons = Icons::new(Theme::default().text);
        let mut panel = Panel::new(Some(rig.services.clone()), None, false, false);
        rig.network.send(Some(wifi_state())).unwrap();
        settle(context);
        refused(&mut panel, &mut icons, "Wi-Fi", true);
    });
}

/// A model takes a command, and its service refuses it later: the panel says so while it is on
/// screen, and nothing of what was refused behind a page or with no view at all.
#[test]
fn a_command_refused_after_its_model_took_it_is_said() {
    on_context(|context| {
        let (rig, mut panel) = full(context);
        let mut icons = Icons::new(Theme::default().text);
        let refusals: [(&str, &dyn Fn()); 5] = [
            ("network", &|| {
                let refuse = |s: &mut Option<NetworkState>| s.as_mut().unwrap().refused += 1;
                rig.network.send_modify(refuse);
            }),
            ("bluetooth", &|| {
                let refuse = |s: &mut Option<BluetoothState>| s.as_mut().unwrap().refused += 1;
                rig.bluetooth.send_modify(refuse);
            }),
            ("audio", &|| rig.audio.send_modify(|s| s.refused += 1)),
            ("battery", &|| rig.battery.send_modify(|s| s.refused += 1)),
            ("media", &|| rig.media.send_modify(|s| s.refused += 1)),
        ];
        let mut wrong = Vec::new();
        for (model, refuse) in refusals {
            panel.show(None);
            let mut ui = view(&mut panel, &mut icons);
            assert!(!says(&ui, FAILED), "{model}");
            refuse();
            settle(context);
            panel.turn(&mut ui, &mut icons);
            if !says(&ui, FAILED) {
                wrong.push(format!("{model}: the panel is silent"));
            }
            panel.closed(&mut ui);

            // The surface builds the view again, as for another text size, in the turn the
            // refusal comes in.
            panel.show(None);
            view(&mut panel, &mut icons);
            refuse();
            settle(context);
            let mut ui = view(&mut panel, &mut icons);
            panel.turn(&mut ui, &mut icons);
            if !says(&ui, FAILED) {
                wrong.push(format!("{model}: the view built again is silent"));
            }
            panel.closed(&mut ui);
            refuse();
            settle(context);
            panel.show(None);
            let mut ui = view(&mut panel, &mut icons);
            panel.turn(&mut ui, &mut icons);
            if says(&ui, FAILED) {
                wrong.push(format!("{model}: said at the next opening"));
            }
            panel.closed(&mut ui);

            panel.show(Some(Page::Battery));
            let mut ui = view(&mut panel, &mut icons);
            refuse();
            settle(context);
            panel.turn(&mut ui, &mut icons);
            panel.closed(&mut ui);
            panel.show(None);
            let mut ui = view(&mut panel, &mut icons);
            panel.turn(&mut ui, &mut icons);
            if says(&ui, FAILED) {
                wrong.push(format!("{model}: said after a page"));
            }
            panel.closed(&mut ui);
        }
        assert_eq!(wrong, Vec::<String>::new());
    });
}

/// The first drawing of a page that scrolls describes what the model already knows: Orca reads
/// the description as the page opens, and it is not written again.
#[test]
fn the_first_drawing_of_a_page_describes_what_it_scrolls() {
    on_context(|context| {
        let (_rig, mut panel) = full(context);
        panel.set_height(300.0);
        panel.show(Some(Page::Battery));
        let ui = view(&mut panel, &mut Icons::new(Theme::default().text));
        let content = ui.widget(Ui::ROOT).children[0];
        let said = ui.description(content).unwrap_or_default();
        assert!(said.contains("2 h 0 min left"), "{said:?}");
    });
}

/// A panel with every tile, its sliders, a player and a battery.
pub(crate) fn full(context: &glib::MainContext) -> (Rig, Panel) {
    let rig = rig();
    let (device, path) = fake_rfkill(1);
    // The panel reads it through its open file.
    std::fs::remove_file(path).expect("the fake rfkill goes");
    let mut panel = Panel::new(Some(rig.services.clone()), Some(device), false, false);
    let settings = crate::night_light::tests::settings_over(&gio::null_settings_backend_new());
    panel.night_light = Some(night_light::Tile::over(settings));
    rig.network.send(Some(wifi_state())).unwrap();
    rig.bluetooth.send(Some(bluetooth_state())).unwrap();
    rig.audio.send(audio_state()).unwrap();
    rig.battery.send(battery_state()).unwrap();
    rig.media
        .send(MediaState {
            players: vec![player()],
            current: Some(0),
            refused: 0,
            settled: true,
        })
        .unwrap();
    settle(context);
    let tiles = panel.shown_tiles(&panel.present());
    assert_eq!(tiles.len(), TileKind::ALL.len(), "a tile is missing");
    (rig, panel)
}

/// Fills every list of `rig`'s models: as many entries as the models keep, and 8 VPNs, whose
/// number has no limit.
pub(crate) fn crowd(rig: &Rig, context: &glib::MainContext) {
    use athanor_services::{audio, bluetooth, network};

    let mut state = wifi_state();
    let wifi = state.wifi.as_mut().expect("a Wi-Fi device");
    wifi.networks = (0..network::MAX_NETWORKS)
        .map(|n| network::Network {
            ssid: format!("network-{n}").into_bytes(),
            label: format!("Network {n}"),
            strength: 50,
            security: network::Security::Open,
            access_point: format!("/ap/{n}"),
            link: Link::Idle,
            active: None,
            saved: None,
        })
        .collect();
    state.vpns = (0..8)
        .map(|n| network::Vpn {
            connection: format!("/vpn/{n}"),
            label: format!("VPN {n}"),
            active: None,
            link: Link::Idle,
        })
        .collect();
    rig.network.send(Some(state)).unwrap();

    let mut state = bluetooth_state();
    state.paired = (0..bluetooth::MAX_DEVICES)
        .map(|n| bluetooth::Device {
            path: format!("/hci0/dev_{n}"),
            label: format!("Device {n}"),
            icon: "audio-headphones-symbolic",
            paired: true,
            connected: false,
        })
        .collect();
    rig.bluetooth.send(Some(state)).unwrap();

    let mut state = audio_state();
    let more = |name: &str| {
        let devices = (1..audio::MAX_DEVICES).map(|n| sink(&format!("{name} {n}"), 50.0));
        devices.collect::<Vec<_>>()
    };
    state.outputs.extend(more("speakers"));
    state.inputs.extend(more("mic"));
    state.streams = (0..audio::MAX_STREAMS as u32)
        .map(|index| audio::Stream {
            index,
            label: format!("Application {index}"),
            percent: 50.0,
            muted: false,
        })
        .collect();
    rig.audio.send(state).unwrap();
    settle(context);
}

#[test]
fn without_the_models_only_dark_mode_shows_and_a_page_says_it_is_unavailable() {
    on_context(|_| {
        let mut icons = Icons::new(Theme::default().text);
        let mut panel = Panel::new(None, None, true, false);
        let mut ui = view(&mut panel, &mut icons);
        let tiles: Vec<&str> = shown(&ui)
            .into_iter()
            .filter(|&id| matches!(ui.widget(id).kind, Kind::Tile(_)))
            .filter_map(|id| text(&ui, id))
            .collect();
        assert_eq!(tiles, ["Dark mode"]);
        assert!(
            ui.is_active(named(&ui, "Dark mode")),
            "dark as the compositor keeps it"
        );
        panel.set_dark(Some(&mut ui), false);
        assert!(!ui.is_active(named(&ui, "Dark mode")));
        panel.show(Some(Page::Battery));
        ui = view(&mut panel, &mut icons);
        assert!(says(&ui, "The Power page is not available yet."));
    });
}

/// The tile's subtitle: the text under its title.
fn subtitle(ui: &Ui, id: WidgetId) -> &str {
    match &ui.widget(id).kind {
        Kind::Tile(tile) => &tile.subtitle,
        _ => panic!("not a tile"),
    }
}

#[test]
fn the_night_light_tile_shows_the_state_and_a_press_writes_until_alone() {
    on_context(|_| {
        let settings = crate::night_light::tests::settings();
        // A schedule that covers the whole day, so the answer does not depend on the hour.
        settings.set_boolean("enabled", true).expect("writable");
        settings.set_uint("from", 0).expect("writable");
        settings.set_uint("to", 0).expect("writable");
        let mut icons = Icons::new(Theme::default().text);
        // Outside the own compositor the tile is absent.
        let mut elsewhere = Panel::new(None, None, false, false);
        assert!(!says(&view(&mut elsewhere, &mut icons), "Night light"));

        let mut panel = Panel::new(None, None, false, true);
        panel.night_light = Some(night_light::Tile::over(settings.clone()));
        let mut ui = view(&mut panel, &mut icons);
        let tile = named(&ui, "Night light");
        assert!(ui.is_active(tile), "the schedule shows night light");
        assert_eq!(subtitle(&ui, tile), "On");

        press(&mut panel, &mut ui, tile);
        assert!(settings.int64("until") > 0, "the press wrote until");
        assert!(settings.boolean("enabled"), "and not enabled");
        assert_eq!(panel.turn(&mut ui, &mut icons), Action::Done);
        assert_eq!(subtitle(&ui, tile), "Off", "the tile follows the keys");
        assert!(!ui.is_active(tile));

        press(&mut panel, &mut ui, tile);
        assert_eq!(
            settings.int64("until"),
            0,
            "the second press gives the schedule back"
        );
        panel.turn(&mut ui, &mut icons);
        assert_eq!(subtitle(&ui, tile), "On");
    });
}

#[test]
fn an_offline_network_and_a_muted_sink_show_as_such() {
    on_context(|context| {
        let rig = rig();
        let mut icons = Icons::new(Theme::default().text);
        let mut panel = Panel::new(Some(rig.services.clone()), None, false, false);
        rig.network.send(Some(wifi_state())).unwrap();
        rig.audio.send(audio_state()).unwrap();
        settle(context);
        let mut ui = view(&mut panel, &mut icons);
        panel.turn(&mut ui, &mut icons);
        let wifi = named(&ui, "Wi-Fi");
        let mute = named(&ui, "Mute output");
        assert!(ui.is_active(wifi) && !ui.is_active(mute));
        assert_eq!(subtitle(&ui, wifi), "On");

        // No wire and the radio off, and the output muted by someone else.
        let mut offline = wifi_state();
        if let Some(radio) = &mut offline.wifi {
            radio.enabled = false;
        }
        let mut muted = audio_state();
        muted.outputs[0].muted = true;
        rig.network.send(Some(offline)).unwrap();
        rig.audio.send(muted).unwrap();
        settle(context);
        panel.turn(&mut ui, &mut icons);
        assert!(!ui.is_active(wifi), "the offline network shows off");
        assert_eq!(subtitle(&ui, wifi), "Off");
        assert!(ui.is_active(mute), "the muted sink shows muted");
        assert!(
            !ui.is_active(named(&ui, "Mute microphone")),
            "only the sink that is muted"
        );
    });
}
