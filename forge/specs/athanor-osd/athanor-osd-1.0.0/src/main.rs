//! athanor-osd: the on-screen display of doc_osd.md, steps 1 to 4b of OD17. It serves the
//! volume, mute, microphone, brightness, airplane, touchpad and media keys on
//! `os.athanor.Osd1`, carries each out through the audio, battery or media model of
//! athanor-services or its airplane mode, which serves the bar's switch too (`SetAirplane`), and
//! shows it on a Sal layer surface, as it shows a backlight change the battery model did not
//! command, a radio block by a hardware switch, and the compositor's layout and touchpad
//! changes (OD5). It draws the end-of-session dialogs of `AskLogOut`, `AskRestart` and
//! `AskPowerOff` on the same surface and ends the session through logind and the user's systemd
//! (OD18). It numbers the outputs on `IdentifyOutputs` and when the set of enabled outputs
//! changes (OD19), asks what was plugged into a combo jack when athanor-sessiond calls
//! `ConfirmHeadset` and hands the answer to the audio model (OD19), and shows the display mode
//! those outputs settle into (OD14). While the bar
//! does not run it draws the pairing prompts athanor-sessiond asks of it (OD20, [`pairing`]). Started as `cosmic-osd`, the link its package installs at OD17's retirement
//! step, it is a one-shot client of its own interface instead (OD3, [`link`]). It holds logind's
//! `handle-power-key` inhibitor while it runs, asked again until logind gives it, so the power
//! key opens its dialog (M10).
//!
//! It takes its name once the compositor accepted a surface of its own on the overlay layer, or
//! while no output is there to ask with, and ends with an error when the compositor refuses it.
//! A dialog's call and a pairing prompt wait while that answer is awaited, and only then: with no
//! output a power-off counts down unseen and is carried out, and a pairing is answered no.
//!
//! Two threads of its own, both started after Landlock: Tokio's, which serves the bus and runs
//! the models and the keys' core, and the toolkit's loop on the main thread, with GLib's
//! main context in it. The core hands what to show to the main thread over a channel, which a
//! task of GLib's context drains into the surfaces' queue. The overlay's channels are
//! bounded: the bus drops a key the core's queue cannot hold (`bus::KEYS`), and refuses a
//! dialog's call past `bus::ASKS`, the core refuses a request that airplane mode has no room
//! for, and the core waits
//! for room in the surfaces' channel ([`VIEWS`]), so a stalled main thread holds the keys at
//! the bus rather than a growing queue.

mod session;
mod surface;

use std::cell::RefCell;
use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use athanor_osd::dialog::Answer;
use athanor_osd::logic::{self, Compositor, Core, Effect, Key, Part};
use athanor_osd::pairing;
use athanor_osd::{bus, confine, i18n, link};
use athanor_sal::driver::{self, Layer};
use athanor_sal::LayerProbe;
use athanor_services::agents::{self, Units};
use athanor_services::airplane::{self, Failure, Switch};
use athanor_services::audio::{self, AudioCommand, AudioState, ClientIdentity};
use athanor_services::battery::{self, BatteryCommand, BatteryState, BACKLIGHT_ROOT, LEDS_ROOT};
use athanor_services::logind;
use athanor_services::media::{self, MediaCommand, MediaState};
use athanor_services::network::{self, NetworkState};
use athanor_services::rfkill;
use athanor_services::runtime::Buses;
use athanor_services::Bus;
use athanor_style::appearance::Watch;
use athanor_sulphur_client::glib_loop::GlibSource;
use athanor_sulphur_client::Client;
use athanor_unit::dirs::Dirs;
use athanor_unit::{journal, sandbox};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch};
use wayland_client::Connection;

use session::{Event, Session};
use surface::{Input, Osd};

/// What the core may hand the surfaces ahead of the main thread: past it, the core waits.
const VIEWS: usize = 16;
/// The compositor client's events queued for the core at most: past it, one is dropped.
const COMPOSITOR: usize = 16;
/// The dialog's answers queued for the core at most: a person answers once a dialog.
const ANSWERS: usize = 4;
/// The pairing prompt's answers queued for the relay at most: a person answers once a prompt.
const PAIRING_ANSWERS: usize = 4;

fn main() -> ExitCode {
    athanor_unit::panic::install();
    let mut args = env::args_os();
    let named = args.next().map(PathBuf::from);
    if named.as_deref().and_then(Path::file_name) == Some(std::ffi::OsStr::new(link::NAME)) {
        return client(args.map(|arg| arg.to_string_lossy().into_owned()));
    }
    journal::init();
    let Some(dirs) = Dirs::from_vars("athanor-osd", |name| env::var_os(name)) else {
        tracing::error!("no absolute XDG_RUNTIME_DIR, or no absolute HOME to place the cache");
        return ExitCode::FAILURE;
    };
    let mut grants = confine::overlay(&dirs, Path::new(rfkill::DEVICE), |name| env::var_os(name));
    let backlights = confine::backlights(Path::new(BACKLIGHT_ROOT), Path::new(LEDS_ROOT));
    if backlights.screen.is_none() {
        tracing::info!("no screen backlight; the brightness keys show nothing");
    }
    if backlights.keyboard.is_none() {
        tracing::info!("no keyboard backlight; its keys show nothing");
    }
    grants.read.extend(backlights.read);
    if let Err(error) = sandbox::ensure_single_threaded().and_then(|()| grants.apply()) {
        tracing::error!(%error, "cannot confine the overlay with Landlock; refusing to run unconfined");
        return ExitCode::FAILURE;
    }
    i18n::init();

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("athanor-osd-bus")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!(%error, "cannot start the Tokio runtime");
            return ExitCode::FAILURE;
        }
    };
    let (views, mut view_rx) = mpsc::channel::<Input>(VIEWS);
    let (compositor, compositor_rx) = mpsc::channel::<Compositor>(COMPOSITOR);
    let (answers, answer_rx) = mpsc::channel::<(u64, Answer)>(ANSWERS);
    let (pairing_answers, pairing_answer_rx) = mpsc::channel(PAIRING_ANSWERS);
    let pairing_views = views.clone();
    let (ready, ready_rx) = oneshot::channel();
    let (answered, answered_rx) = watch::channel(false);
    // Here, so the headset dialog's surface sends its answer to the model itself (OD19).
    let identity = ClientIdentity {
        name: "athanor-osd",
        id: "os.athanor.Osd",
    };
    let (state, commands) = audio::spawn(runtime.handle(), identity);
    let headset_commands = commands.clone();
    runtime.spawn(async move {
        let handle = tokio::runtime::Handle::current();
        // Beside the keys: a slow athanor-sessiond or systemd delays no key.
        handle.spawn(pairing_prompts(
            Buses::new(handle.clone()),
            pairing_answer_rx,
            answered_rx.clone(),
            pairing_views,
        ));
        // The model registers no secret agent: Wi-Fi passwords are athanor-polkit-agent's (LP12).
        let (network, network_commands) = network::spawn(&handle, Buses::new(handle.clone()));
        let (media, media_commands) = media::spawn(&handle, Buses::new(handle.clone()));
        let lights = battery::spawn(
            &handle,
            Buses::new(handle.clone()),
            PathBuf::from(BACKLIGHT_ROOT),
            PathBuf::from(LEDS_ROOT),
        );
        // Spawned, not awaited: this request delays neither the bus name nor a call (M10).
        handle.spawn(hold_power_key(Buses::new(handle.clone())));
        let (keys, key_rx) = mpsc::channel(bus::KEYS);
        let (asks, ask_rx) = mpsc::channel(bus::ASKS);
        let (headsets, headset_rx) = mpsc::channel(bus::ASKS);
        let (airplanes, airplane_rx) = mpsc::channel(bus::ASKS);
        let airplane = airplane::spawn(
            &handle,
            Buses::new(handle.clone()),
            network.clone(),
            network_commands,
        );
        if ready_rx.await.is_err() {
            tracing::error!("the overlay's loop ended before the compositor's answer");
            return;
        }
        // Held for the life of the service: dropping them releases the name.
        let _connections = match bus::serve(keys, asks, headsets, airplanes).await {
            Ok(connections) => connections,
            Err(error) => {
                let error = format!("cannot serve {} on the session bus: {error}", bus::NAME);
                if views.send(Input::Fail(error)).await.is_err() {
                    tracing::error!("the overlay's loop ended before the bus failed");
                }
                return;
            }
        };
        let models = Models {
            state,
            commands,
            battery: lights.0,
            battery_commands: lights.1,
            network,
            airplane,
            media,
            media_commands,
        };
        let buses = Buses::new(handle.clone());
        let session = Session::new(buses.clone(), logind::follow_locked(&handle, buses));
        let from_surface = FromSurface {
            compositor: compositor_rx,
            answers: answer_rx,
        };
        drive(
            Core::default(),
            (key_rx, ask_rx, headset_rx, airplane_rx),
            answered_rx,
            from_surface,
            models,
            session,
            &views,
        )
        .await;
        // Without its core the overlay would take no key: it ends, and systemd restarts it.
        if views
            .send(Input::Fail("the keys' core stopped".into()))
            .await
            .is_err()
        {
            tracing::error!("the overlay's loop ended before its core");
        }
    });

    let glib = match GlibSource::new() {
        Ok(glib) => glib,
        Err(error) => {
            tracing::error!(%error, "cannot run GLib's main context");
            return ExitCode::FAILURE;
        }
    };
    let inputs: Rc<RefCell<Vec<Input>>> = Rc::default();
    {
        let inputs = inputs.clone();
        glib::MainContext::default().spawn_local(async move {
            while let Some(input) = view_rx.recv().await {
                inputs.borrow_mut().push(input);
            }
        });
    }
    let client = Connection::connect_to_env()
        .map_err(|error| error.to_string())
        .and_then(|connection| {
            Client::connect_wayland(&connection).map_err(|error| error.to_string())
        });
    let client = match client {
        Ok(client) => Some(client),
        Err(error) => {
            tracing::warn!(%error, "no compositor client; the overlay shows on the first output");
            None
        }
    };
    // The thread's appearance watch, made before any surface calls `appearance::watch`.
    let watch = Watch::new();
    let probe = LayerProbe::new(Layer::Overlay, "athanor-osd-probe", move || {
        if ready.send(()).is_err() {
            tracing::error!("the bus' task ended before the compositor's answer");
        }
    });
    let result = driver::run_with_both(
        Osd::new(
            inputs,
            client,
            compositor,
            answers,
            pairing_answers,
            headset_commands,
            (probe, answered),
        ),
        glib,
        watch,
    );
    runtime.shutdown_timeout(Duration::from_secs(1));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "the overlay stopped");
            ExitCode::FAILURE
        }
    }
}

/// Serves `os.athanor.PairingPrompt1` and attaches to athanor-sessiond's `os.athanor.Agents1`,
/// admitting its owner as athanor-sessiond.service before anything is drawn (OD20, SD24), and
/// relays its prompts to the surfaces, waiting while `answered` is false. A failure leaves
/// the prompt to the bar: athanor-sessiond refuses a request with no surface attached.
async fn pairing_prompts(
    buses: Buses,
    answers: mpsc::Receiver<(u32, bool)>,
    answered: watch::Receiver<bool>,
    views: mpsc::Sender<Input>,
) {
    let started = async {
        let session = buses.connection(Bus::Session).await?;
        // systemd is asked on a connection that serves nothing (#1035).
        let query = zbus::Connection::session().await?;
        let units = Units::new(&query).await?;
        let handle = tokio::runtime::Handle::current();
        Ok::<_, zbus::Error>(agents::surface(&handle, session, Arc::new(units)))
    };
    match started.await {
        Ok(requests) => pairing::relay(requests, answers, answered, views, Input::Pairing).await,
        Err(error) => tracing::error!(%error, "the pairing prompts are not served"),
    }
}

/// The models the keys act through.
struct Models {
    state: watch::Receiver<AudioState>,
    commands: mpsc::UnboundedSender<AudioCommand>,
    battery: watch::Receiver<BatteryState>,
    battery_commands: mpsc::UnboundedSender<BatteryCommand>,
    network: watch::Receiver<Option<NetworkState>>,
    airplane: mpsc::Sender<airplane::Request>,
    media: watch::Receiver<MediaState>,
    media_commands: mpsc::UnboundedSender<MediaCommand>,
}

/// Started as `cosmic-osd` (OD3): the call of `os.athanor.Osd1` the arguments name, then the
/// exit; a refused argument exits with status 2 and one line on standard error.
fn client(args: impl Iterator<Item = String>) -> ExitCode {
    let call = match link::parse(args) {
        Ok(call) => call,
        Err(line) => {
            eprintln!("{line}");
            return ExitCode::from(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("{}: cannot start: {error}", link::NAME);
            return ExitCode::FAILURE;
        }
    };
    let called = runtime.block_on(async {
        let connection = zbus::Connection::session().await?;
        connection
            .call_method(
                Some(bus::NAME),
                bus::PATH,
                Some(bus::NAME),
                call.method(),
                &(),
            )
            .await
    });
    match called {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}: {} failed: {error}", link::NAME, call.method());
            ExitCode::FAILURE
        }
    }
}

/// What the surfaces hand the core.
struct FromSurface {
    compositor: mpsc::Receiver<Compositor>,
    answers: mpsc::Receiver<(u64, Answer)>,
}

/// Holds logind's `handle-power-key` inhibitor for the life of the service (M10), so the power
/// key opens the dialog. Each failure is logged and logind is asked again, after a wait that
/// starts at a second and doubles to a minute: the program keeps serving meanwhile, since an
/// exit would only restart it toward its start limit.
async fn hold_power_key(buses: Buses) {
    let mut delay = logic::POWER_KEY_RETRY;
    loop {
        match logind::hold_power_key(&buses).await {
            Ok(held) => {
                tracing::info!("the power key's inhibitor is held");
                // Closing the descriptor gives the power key back to logind.
                let _held = held;
                std::future::pending::<()>().await;
            }
            Err(error) => {
                tracing::error!(%error, retry_in = ?delay, "logind gave no handle-power-key inhibitor; the power key may power off without the dialog until it does");
                tokio::time::sleep(delay).await;
                delay = logic::next_retry(delay);
            }
        }
    }
}

/// Hands `request` to airplane mode without waiting for room, so the other keys are served while a
/// radio does not answer. One that finds none is answered here, and is not taken.
fn set_airplane(airplane: &mpsc::Sender<airplane::Request>, request: airplane::Request) -> bool {
    let Err(error) = airplane.try_send(request) else {
        return true;
    };
    let why = match error {
        TrySendError::Full(_) => "airplane mode is behind; the request is refused",
        TrySendError::Closed(_) => "airplane mode stopped; the request is refused",
    };
    let ((_, switch), reply) = error.into_inner();
    tracing::warn!(?switch, "{why}");
    // A caller that left hears nothing.
    reply.send(Err(Failure::Refused(why.to_owned()))).ok();
    false
}

/// The keys' core: each key against the models' states, their changes, the compositor's events,
/// and the clock of the timeout and the announcement. Ends when the bus, the audio model or the
/// surfaces do. The battery, network and media models follow their buses and services through
/// every restart, and end only with the senders held here. A dialog's call waits in its queue
/// while `answered` is false, the compositor's answer still to come. It does not wait for an
/// output: with none, a power-off, a restart or a log-out counts down unseen and is carried out
/// at the end of its time.
async fn drive(
    mut core: Core,
    (mut keys, mut asks, mut headsets, mut airplanes): (
        mpsc::Receiver<Key>,
        mpsc::Receiver<bus::Asked>,
        mpsc::Receiver<bus::Headset>,
        mpsc::Receiver<airplane::Request>,
    ),
    mut answered: watch::Receiver<bool>,
    from_surface: FromSurface,
    models: Models,
    mut session: Session,
    views: &mpsc::Sender<Input>,
) {
    let FromSurface {
        mut compositor,
        mut answers,
    } = from_surface;
    let Models {
        mut state,
        commands,
        mut battery,
        battery_commands,
        mut network,
        airplane,
        mut media,
        media_commands,
    } = models;
    let mut lit = true;
    let (mut radios, mut players, mut client, mut asking) = (true, true, true, true);
    // The airplane mode the last key that was taken asked for, and its answer still to come.
    let mut outcome: Option<(bool, oneshot::Receiver<Result<(), Failure>>)> = None;
    loop {
        let deadline = core.deadline();
        // Never reached while `deadline` is `None`: the branch is off then.
        let wake = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));
        let countdown = session.next();
        let tick = countdown.unwrap_or(wake);
        // What goes to the surfaces beside the core's views: a dialog, or the outputs' numbers.
        let mut to_surfaces = None;
        let shows = *answered.borrow_and_update();
        let effects = tokio::select! {
            key = keys.recv() => match key {
                Some(Key::IdentifyOutputs) => {
                    to_surfaces = Some(Input::Identify(true));
                    Vec::new()
                }
                Some(Key::DismissOutputIdentifiers) => {
                    to_surfaces = Some(Input::Identify(false));
                    Vec::new()
                }
                Some(key) => {
                    let seen = state.borrow().clone();
                    core.key(key, &seen, Instant::now())
                }
                None => {
                    tracing::error!("the bus stopped; the overlay takes no more keys");
                    return;
                }
            },
            changed = answered.changed() => {
                if changed.is_err() {
                    tracing::error!("the overlay's surfaces are gone");
                    return;
                }
                Vec::new()
            }
            asked = asks.recv(), if shows => match asked {
                Some((ask, reply)) => {
                    let opened = session.ask(ask).await;
                    let answer = opened.as_ref().map(|_| ()).map_err(Clone::clone);
                    to_surfaces = opened.ok();
                    if reply.send(answer).is_err() {
                        tracing::info!(?ask, "the dialog's caller left before its answer");
                    }
                    Vec::new()
                }
                None => {
                    tracing::error!("the bus stopped; the overlay opens no more dialogs");
                    return;
                }
            },
            asked = headsets.recv(), if shows => match asked {
                Some((card, reply)) => {
                    // The caller hears Ok once the question goes to the surfaces, unlocked; the
                    // surface still drops it while another dialog is open (`show_headset`).
                    let opened = session.headset(card).await;
                    let answer = opened.as_ref().map(|_| ()).map_err(Clone::clone);
                    to_surfaces = opened.ok();
                    if reply.send(answer).is_err() {
                        tracing::info!(card, "the headset dialog's caller left before its answer");
                    }
                    Vec::new()
                }
                None => {
                    tracing::error!("the bus stopped; the overlay opens no more headset dialogs");
                    return;
                }
            },
            asked = airplanes.recv() => match asked {
                Some(request) => {
                    set_airplane(&airplane, request);
                    Vec::new()
                }
                None => {
                    tracing::error!("the bus stopped; the overlay sets airplane mode no more");
                    return;
                }
            },
            (on, answer) = async {
                match &mut outcome {
                    Some((on, answer)) => (*on, answer.await),
                    None => std::future::pending().await,
                }
            } => {
                outcome = None;
                match answer {
                    Ok(Err(Failure::OnlyBluetooth(_))) => core.bluetooth_stayed(on, Instant::now()),
                    // The network model's state tells the rest.
                    _ => Vec::new(),
                }
            }
            changed = state.changed() => match changed {
                Ok(()) => {
                    let seen = state.borrow_and_update().clone();
                    core.observe(&seen, Instant::now())
                }
                Err(_) => {
                    tracing::error!("the audio model stopped");
                    return;
                }
            },
            changed = battery.changed(), if lit => match changed {
                Ok(()) => {
                    let lights = battery.borrow_and_update().clone();
                    let seen = state.borrow().clone();
                    core.observe_battery(&lights, &seen, Instant::now())
                }
                Err(_) => {
                    tracing::warn!("the battery model stopped; the brightness keys are unavailable");
                    lit = false;
                    let seen = state.borrow().clone();
                    core.lost(Part::Battery, &seen, Instant::now())
                }
            },
            changed = network.changed(), if radios => match changed {
                Ok(()) => {
                    let seen = network.borrow_and_update().clone();
                    core.observe_network(seen.as_ref(), Instant::now())
                }
                Err(_) => {
                    tracing::warn!("the network model stopped; the airplane key is unavailable");
                    radios = false;
                    let seen = state.borrow().clone();
                    core.lost(Part::Network, &seen, Instant::now())
                }
            },
            changed = media.changed(), if players => {
                match changed {
                    Ok(()) => {
                        core.observe_media(&media.borrow_and_update());
                        Vec::new()
                    }
                    Err(_) => {
                        tracing::warn!("the media model stopped; the media keys are unavailable");
                        players = false;
                        let seen = state.borrow().clone();
                        core.lost(Part::Media, &seen, Instant::now())
                    }
                }
            }
            event = compositor.recv(), if client => match event {
                Some(event) => core.compositor(event, Instant::now()),
                None => {
                    tracing::info!(
                        "no compositor client; the layout, the touchpad and the display mode show nothing"
                    );
                    client = false;
                    Vec::new()
                }
            },
            answer = answers.recv(), if asking => {
                match answer {
                    Some((id, answer)) => to_surfaces = session.answer(id, answer),
                    None => {
                        tracing::error!("the surfaces stopped answering; a dialog counts down alone");
                        asking = false;
                    }
                }
                Vec::new()
            }
            event = session.event() => match event {
                Event::Withdrawn(closed) => {
                    to_surfaces = Some(closed);
                    Vec::new()
                }
                Event::Failed(end) => core.not_ended(end, Instant::now()),
            },
            () = tokio::time::sleep_until(tick.into()), if countdown.is_some() => {
                to_surfaces = session.tick();
                Vec::new()
            }
            () = tokio::time::sleep_until(wake.into()), if deadline.is_some() => {
                let seen = state.borrow().clone();
                core.tick(&seen, Instant::now())
            }
        };
        if let Some(input) = to_surfaces {
            if views.send(input).await.is_err() {
                tracing::error!("the overlay's surfaces are gone");
                return;
            }
        }
        for effect in effects {
            match effect {
                Effect::Airplane(on) => {
                    let asked = (Instant::now(), Switch::Airplane(on));
                    let (reply, answer) = oneshot::channel();
                    // The answer to an earlier key says nothing of this one, unless this one is
                    // not taken.
                    if set_airplane(&airplane, (asked, reply)) {
                        outcome = Some((on, answer));
                    }
                }
                Effect::Media(command) => {
                    if media_commands.send(command).is_err() {
                        tracing::warn!("the media model stopped; the key is not carried out");
                    }
                }
                Effect::Command(command) => {
                    if commands.send(command).is_err() {
                        tracing::error!("the audio model stopped; the key is not carried out");
                    }
                }
                Effect::Battery(command) => {
                    if battery_commands.send(command).is_err() {
                        tracing::warn!("the battery model stopped; the key is not carried out");
                    }
                }
                Effect::View(view) => {
                    if views.send(Input::View(view)).await.is_err() {
                        tracing::error!("the overlay's surfaces are gone");
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use athanor_osd::dialog::Ask;
    use athanor_osd::logic::View;
    use athanor_services::audio::Device;
    use tokio::time::timeout;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// The core, with the bus, the surfaces and the models played by the test.
    struct Played {
        keys: mpsc::Sender<Key>,
        asks: mpsc::Sender<bus::Asked>,
        airplanes: mpsc::Sender<airplane::Request>,
        answered: watch::Sender<bool>,
        shown: mpsc::Receiver<Input>,
        network: watch::Sender<Option<NetworkState>>,
        audio_commands: mpsc::UnboundedReceiver<AudioCommand>,
        /// What reaches airplane mode, which has room for one request.
        radios: mpsc::Receiver<airplane::Request>,
        _headsets: mpsc::Sender<bus::Headset>,
        _compositor: mpsc::Sender<Compositor>,
        _answers: mpsc::Sender<(u64, Answer)>,
        _audio: watch::Sender<AudioState>,
        _battery: watch::Sender<BatteryState>,
        _media: watch::Sender<MediaState>,
    }

    fn played(audio: AudioState) -> Played {
        let (keys, key_rx) = mpsc::channel(1);
        let (asks, ask_rx) = mpsc::channel(1);
        let (_headsets, headset_rx) = mpsc::channel(1);
        let (airplanes, airplane_rx) = mpsc::channel(1);
        let (answered, answered_rx) = watch::channel(false);
        let (_compositor, compositor) = mpsc::channel(1);
        let (_answers, answers) = mpsc::channel(1);
        let (_audio, state) = watch::channel(audio);
        let (commands, audio_commands) = mpsc::unbounded_channel();
        let (_battery, battery) = watch::channel(BatteryState::default());
        let (network, network_rx) = watch::channel(None);
        let (airplane, radios) = mpsc::channel(1);
        let (_media, media) = watch::channel(MediaState::default());
        let models = Models {
            state,
            commands,
            battery,
            battery_commands: mpsc::unbounded_channel().0,
            network: network_rx,
            airplane,
            media,
            media_commands: mpsc::unbounded_channel().0,
        };
        let (views, shown) = mpsc::channel(4);
        tokio::spawn(async move {
            drive(
                Core::default(),
                (key_rx, ask_rx, headset_rx, airplane_rx),
                answered_rx,
                FromSurface {
                    compositor,
                    answers,
                },
                models,
                Session::new(
                    Buses::new(tokio::runtime::Handle::current()),
                    watch::channel(None).1,
                ),
                &views,
            )
            .await;
        });
        Played {
            keys,
            asks,
            airplanes,
            answered,
            shown,
            network,
            audio_commands,
            radios,
            _headsets,
            _compositor,
            _answers,
            _audio,
            _battery,
            _media,
        }
    }

    impl Played {
        /// The network model says airplane mode `on`, and the core has seen it.
        async fn sees_airplane(&self, on: bool) {
            self.network.send_replace(Some(NetworkState {
                wired: None,
                wifi: None,
                vpns: Vec::new(),
                airplane: on,
                hardware_blocked: false,
                refused: 0,
            }));
            tokio::task::yield_now().await;
        }
    }

    /// The bar's switch and the key ask the same task (OD6), the switch without the overlay.
    #[tokio::test]
    async fn the_key_and_the_bars_switch_reach_the_same_airplane_mode() {
        let mut played = played(AudioState::default());
        let (reply, answer) = oneshot::channel();
        let asked = Instant::now();
        let request = ((asked, Switch::Airplane(true)), reply);
        played.airplanes.send(request).await.unwrap();
        let ((at, switch), reply) = timeout(WAIT, played.radios.recv())
            .await
            .expect("asked in time")
            .expect("the core runs");
        assert_eq!(switch, Switch::Airplane(true));
        assert_eq!(at, asked, "the wait in the core counts");
        let stayed = Err(Failure::OnlyBluetooth("Bluetooth stayed on".into()));
        reply.send(stayed.clone()).unwrap();
        assert_eq!(answer.await, Ok(stayed));
        assert!(played.shown.try_recv().is_err(), "nothing is shown");

        played.sees_airplane(true).await;
        played.keys.send(Key::ToggleAirplane).await.unwrap();
        let ((_, switch), _) = timeout(WAIT, played.radios.recv())
            .await
            .expect("asked in time")
            .expect("the core runs");
        let left = Switch::Airplane(false);
        assert_eq!(switch, left, "the key leaves what the switch set");
        assert!(matches!(played.shown.recv().await, Some(Input::View(_))));
    }

    /// Bluetooth did not follow the key: the overlay says so, but not for a press that a later one
    /// took the place of. A press that found no room takes no place.
    #[tokio::test]
    async fn the_key_hears_that_bluetooth_did_not_follow() {
        async fn asked(played: &mut Played, on: bool) -> oneshot::Sender<Result<(), Failure>> {
            let request = timeout(WAIT, played.radios.recv()).await;
            let ((_, switch), reply) = request.expect("asked in time").expect("the core runs");
            assert_eq!(switch, Switch::Airplane(on));
            reply
        }
        async fn text(played: &mut Played) -> String {
            let shown = async {
                loop {
                    match played.shown.recv().await {
                        Some(Input::View(View::Notice(notice))) => return notice.text,
                        // Its timers run meanwhile.
                        Some(_) => {}
                        None => panic!("the core ended"),
                    }
                }
            };
            timeout(WAIT, shown).await.expect("shown in time")
        }
        let stayed = || Err(Failure::OnlyBluetooth("Bluetooth stayed on".into()));

        let mut played = played(AudioState::default());
        played.sees_airplane(false).await;
        played.keys.send(Key::ToggleAirplane).await.unwrap();
        assert_eq!(text(&mut played).await, "Airplane mode off");
        let old = asked(&mut played, true).await;
        // The second press undoes the first, whose answer comes only then.
        played.keys.send(Key::ToggleAirplane).await.unwrap();
        assert_eq!(text(&mut played).await, "Airplane mode off");
        let _new = asked(&mut played, false).await;
        played.sees_airplane(true).await;
        assert_eq!(text(&mut played).await, "Airplane mode on");
        assert!(old.send(stayed()).is_err(), "no one awaits it");

        // The second press finds no room behind the bar's switch: the first one still tells.
        let mut played = self::played(AudioState::default());
        played.sees_airplane(false).await;
        played.keys.send(Key::ToggleAirplane).await.unwrap();
        assert_eq!(text(&mut played).await, "Airplane mode off");
        let taken = asked(&mut played, true).await;
        let request = (
            (Instant::now(), Switch::Airplane(true)),
            oneshot::channel().0,
        );
        played.airplanes.send(request).await.unwrap();
        let full = async {
            while played.radios.is_empty() {
                tokio::task::yield_now().await;
            }
        };
        timeout(WAIT, full).await.expect("the request goes on");
        played.keys.send(Key::ToggleAirplane).await.unwrap();
        assert_eq!(text(&mut played).await, "Airplane mode off");
        played.sees_airplane(true).await;
        assert_eq!(text(&mut played).await, "Airplane mode on");
        taken.send(stayed()).expect("the core awaits it");
        assert_eq!(
            text(&mut played).await,
            "Airplane mode on, but Bluetooth did not turn off"
        );
    }

    /// A radio does not answer: the requests that find no room are refused, and the volume key
    /// is served.
    #[tokio::test]
    async fn a_volume_key_is_served_while_a_radio_does_not_answer() {
        let mut played = played(AudioState {
            outputs: vec![Device {
                name: "speakers".into(),
                label: "Speakers".into(),
                percent: 40.0,
                muted: false,
                balance: None,
                card: None,
            }],
            default_output: Some("speakers".into()),
            settled: true,
            ..AudioState::default()
        });
        played.sees_airplane(false).await;
        let (reply, mut waits) = oneshot::channel();
        let request = ((Instant::now(), Switch::Airplane(true)), reply);
        played.airplanes.send(request).await.unwrap();
        let (reply, refused) = oneshot::channel();
        let request = ((Instant::now(), Switch::Airplane(false)), reply);
        played.airplanes.send(request).await.unwrap();
        played.keys.send(Key::VolumeUp).await.unwrap();
        let command = timeout(WAIT, played.audio_commands.recv())
            .await
            .expect("the volume key is served");
        assert!(matches!(
            command,
            Some(AudioCommand::Volume { sink: true, .. })
        ));
        let refused = timeout(WAIT, refused).await.expect("refused in time");
        assert!(refused.expect("an answer").is_err());
        assert_eq!(waits.try_recv(), Err(oneshot::error::TryRecvError::Empty));

        // The key's own request finds no room either, and holds nothing.
        played.keys.send(Key::ToggleAirplane).await.unwrap();
        played.keys.send(Key::VolumeUp).await.unwrap();
        let command = timeout(WAIT, played.audio_commands.recv())
            .await
            .expect("the volume key is served");
        assert!(command.is_some());
    }

    /// The call reaches logind only then: without a bus the reply is an error, but no answer
    /// comes before the surfaces can show the dialog, and the keys do not wait for it.
    #[tokio::test]
    async fn a_dialogs_call_waits_until_the_surfaces_can_show_it() {
        let mut played = played(AudioState::default());
        let (keys, asks, answered) = (&played.keys, &played.asks, &played.answered);
        let shown = &mut played.shown;

        let (reply, mut answer) = oneshot::channel();
        asks.send((Ask::PowerOff, reply)).await.unwrap();
        for key in [Key::IdentifyOutputs, Key::DismissOutputIdentifiers] {
            keys.send(key).await.unwrap();
            assert!(matches!(shown.recv().await, Some(Input::Identify(_))));
        }
        assert_eq!(
            answer.try_recv(),
            Err(oneshot::error::TryRecvError::Empty),
            "the call waits"
        );

        answered.send(true).unwrap();
        assert!(answer.await.is_ok(), "the call goes on");

        // The first output came after the program was ready: the compositor is asked again.
        answered.send(false).unwrap();
        tokio::task::yield_now().await;
        let (reply, mut answer) = oneshot::channel();
        asks.send((Ask::PowerOff, reply)).await.unwrap();
        tokio::task::yield_now().await;
        for key in [Key::IdentifyOutputs, Key::DismissOutputIdentifiers] {
            keys.send(key).await.unwrap();
            assert!(matches!(shown.recv().await, Some(Input::Identify(_))));
        }
        assert_eq!(
            answer.try_recv(),
            Err(oneshot::error::TryRecvError::Empty),
            "a later call waits as well"
        );
        answered.send(true).unwrap();
        assert!(answer.await.is_ok(), "and goes on");
    }
}
