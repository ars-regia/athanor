//! athanor-osd: the on-screen display of doc_osd.md, steps 1 to 4b of OD17. It serves the
//! volume, mute, microphone, brightness, airplane, touchpad and media keys on
//! `os.athanor.Osd1`, carries each out through the audio, battery, network or media model of
//! athanor-services, or cosmic-comp's touchpad override once OD17 step 5 grants its file, and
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
//! key opens its dialog (M10), and in
//! cosmic-comp's session it rebinds that compositor's system actions to its methods once per
//! user, before Landlock (OD3, [`rebind`]).
//!
//! Two threads of its own, both started after Landlock: Tokio's, which serves the bus and runs
//! the models and the keys' core, and the toolkit's loop on the main thread, with GLib's
//! main context in it. The core hands what to show to the main thread over a channel, which a
//! task of GLib's context drains into the surfaces' queue. The overlay's channels are
//! bounded: the bus drops a key the core's queue cannot hold (`bus::KEYS`), and refuses a
//! dialog's call past `bus::ASKS`, and the core waits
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
use athanor_osd::logic::{self, Compositor, Core, Effect, Key};
use athanor_osd::pairing;
use athanor_osd::{bus, confine, i18n, link, rebind};
use athanor_sal::driver;
use athanor_style::appearance::Watch;
use athanor_services::agents::{self, Units};
use athanor_services::audio::{self, AudioCommand, AudioState, ClientIdentity};
use athanor_services::battery::{self, BatteryCommand, BatteryState, BACKLIGHT_ROOT, LEDS_ROOT};
use athanor_services::logind;
use athanor_services::media::{self, MediaCommand, MediaState};
use athanor_services::network::{self, NetworkCommand, NetworkState};
use athanor_services::runtime::Buses;
use athanor_services::Bus;
use athanor_sulphur_client::glib_loop::GlibSource;
use athanor_sulphur_client::shortcuts::{self, Binding};
use athanor_sulphur_client::Client;
use athanor_unit::dirs::{self as unit_dirs, Dirs};
use athanor_unit::{journal, sandbox};
use tokio::sync::{mpsc, watch};
use wayland_client::Connection;

use session::Session;
use surface::{Input, Osd};

/// CC5's opt-in to amplify above 100 %. It has no store yet (doc_control_center.md CC5), so
/// the keys stop at 100 %.
const AMPLIFY: bool = false;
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
    let mut grants = confine::overlay(&dirs, |name| env::var_os(name));
    // cosmic-comp's session: the user manager has no ATHANOR_OWN_COMPOSITOR there.
    if env::var_os("ATHANOR_OWN_COMPOSITOR").is_none() {
        rebind_cosmic();
        // The touchpad key writes cosmic-comp's override there (OD2, OD12); the unit's
        // ConfigurationDirectory= makes the directory.
        match athanor_sulphur_client::touchpad_override_dir().map(|dir| unit_dirs::own_dir(&dir)) {
            Some(Ok(dir)) => grants.write.push(dir),
            Some(Err(error)) => tracing::warn!(%error, "cosmic-comp's touchpad override is not granted; the touchpad key shows nothing"),
            None => tracing::warn!("no configuration home; the touchpad key shows nothing"),
        }
    }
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
    let (answers, answer_rx) = mpsc::channel::<Answer>(ANSWERS);
    let (pairing_answers, pairing_answer_rx) = mpsc::channel(PAIRING_ANSWERS);
    let pairing_views = views.clone();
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
        // Beside the bus, which is served at once: a slow logind delays no call (M10).
        handle.spawn(hold_power_key(Buses::new(handle.clone())));
        let (keys, key_rx) = mpsc::channel(bus::KEYS);
        let (asks, ask_rx) = mpsc::channel(bus::ASKS);
        let (headsets, headset_rx) = mpsc::channel(bus::ASKS);
        // Held for the life of the service: dropping them releases the name.
        let _connections = match bus::serve(keys, asks, headsets).await {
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
            network_commands,
            media,
            media_commands,
        };
        let session = Session::new(Buses::new(handle.clone()));
        let from_surface = FromSurface {
            compositor: compositor_rx,
            answers: answer_rx,
        };
        drive(
            Core::new(AMPLIFY),
            (key_rx, ask_rx, headset_rx),
            from_surface,
            models,
            session,
            &views,
        )
        .await;
        // Without its core the overlay would take no key: it ends, and systemd restarts it.
        if views.send(Input::Fail("the keys' core stopped".into())).await.is_err() {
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
    let result = driver::run_with_both(
        Osd::new(
            inputs,
            client,
            compositor,
            answers,
            pairing_answers,
            headset_commands,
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
/// relays its prompts to the surfaces. A failure leaves the prompt to the bar: athanor-sessiond
/// refuses a request with no surface attached.
async fn pairing_prompts(
    buses: Buses,
    answers: mpsc::Receiver<(u32, bool)>,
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
        Ok(requests) => pairing::relay(requests, answers, views, Input::Pairing).await,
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
    network_commands: mpsc::UnboundedSender<NetworkCommand>,
    media: watch::Receiver<MediaState>,
    media_commands: mpsc::UnboundedSender<MediaCommand>,
}

/// OD3's rebinding in cosmic-comp's session, once per user and action: the markers live in the
/// unit's state directory. A failure is logged and that action is tried again at the next start;
/// its key keeps the command it had.
fn rebind_cosmic() {
    let state = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")));
    let Some(state) = state else {
        tracing::warn!("no state directory; cosmic-comp's keys are not rebound");
        return;
    };
    for (action, bound) in rebind::rebind_each(&state.join("athanor/osd/keys-bound"), shortcuts::set_system_action_once) {
        match bound {
            Ok(None) => tracing::debug!(action, "the action was rebound once already"),
            Ok(Some(Binding::UserChoice)) => tracing::info!(action, "the action keeps the user's command; its key shows no overlay"),
            Ok(Some(found)) => tracing::info!(action, ?found, "the action calls {}", bus::NAME),
            Err(error) => tracing::warn!(action, %error, "the action is not rebound; the next start tries again"),
        }
    }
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
    answers: mpsc::Receiver<Answer>,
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

/// The keys' core: each key against the models' states, their changes, the compositor's events,
/// and the clock of the timeout and the announcement. Ends when the bus, the audio model or the
/// surfaces do; without the battery model, which ends without the system bus, the brightness
/// keys show nothing, and so do the airplane key without the network model and the media keys
/// without the media model.
async fn drive(
    mut core: Core,
    (mut keys, mut asks, mut headsets): (
        mpsc::Receiver<Key>,
        mpsc::Receiver<bus::Asked>,
        mpsc::Receiver<bus::Headset>,
    ),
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
        network_commands,
        mut media,
        media_commands,
    } = models;
    let mut lit = true;
    let (mut radios, mut players, mut client, mut asking) = (true, true, true, true);
    loop {
        let deadline = core.deadline();
        // Never reached while `deadline` is `None`: the branch is off then.
        let wake = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));
        let countdown = session.next();
        let tick = countdown.unwrap_or(wake);
        // What goes to the surfaces beside the core's views: a dialog, or the outputs' numbers.
        let mut to_surfaces = None;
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
            asked = asks.recv() => match asked {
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
            asked = headsets.recv() => match asked {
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
                    tracing::warn!("the battery model stopped; the brightness keys show nothing");
                    lit = false;
                    // With no backlight left in its state, the core shows nothing for them.
                    let seen = state.borrow().clone();
                    core.observe_battery(&BatteryState::default(), &seen, Instant::now())
                }
            },
            changed = network.changed(), if radios => match changed {
                Ok(()) => {
                    let seen = network.borrow_and_update().clone();
                    core.observe_network(seen.as_ref(), Instant::now())
                }
                Err(_) => {
                    tracing::warn!("the network model stopped; the airplane key shows nothing");
                    radios = false;
                    core.observe_network(None, Instant::now())
                }
            },
            changed = media.changed(), if players => {
                match changed {
                    Ok(()) => core.observe_media(&media.borrow_and_update()),
                    Err(_) => {
                        tracing::warn!("the media model stopped; the media keys show nothing");
                        players = false;
                        core.observe_media(&MediaState::default());
                    }
                }
                Vec::new()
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
                    Some(answer) => to_surfaces = session.answer(answer),
                    None => {
                        tracing::error!("the surfaces stopped answering; a dialog counts down alone");
                        asking = false;
                    }
                }
                Vec::new()
            }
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
        let mut effects = std::collections::VecDeque::from(effects);
        while let Some(effect) = effects.pop_front() {
            match effect {
                Effect::Airplane(on) => {
                    if network_commands.send(NetworkCommand::Airplane(on)).is_err() {
                        tracing::warn!("the network model stopped; the key is not carried out");
                    }
                }
                Effect::Media(command) => {
                    if media_commands.send(command).is_err() {
                        tracing::warn!("the media model stopped; the key is not carried out");
                    }
                }
                Effect::ToggleTouchpadOverride => {
                    // Landlock grants the override's directory in cosmic-comp's session only.
                    // The read, the write and its fsync run on Tokio's blocking pool, not on
                    // the thread that serves the keys.
                    let toggled = tokio::task::spawn_blocking(
                        athanor_sulphur_client::toggle_touchpad_override,
                    )
                    .await;
                    match toggled {
                        Ok(Ok(on)) => effects
                            .extend(core.compositor(Compositor::Touchpad(on), Instant::now())),
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "cannot write cosmic-comp's touchpad override")
                        }
                        Err(error) => {
                            tracing::error!(%error, "the touchpad override's task ended early")
                        }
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
