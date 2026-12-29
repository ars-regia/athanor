//! athanor-sulphur: Athanor's Wayland compositor on Smithay (doc_own_stack.md, milestone
//! C1). It runs nested, on the winit backend, in a parent compositor, headless, on virtual
//! outputs drawn off screen (OS6), or on the monitors of the seat's GPU through DRM and KMS.

// One function writes a client's wl_shm buffer through a raw pointer (`capture::copy_into`);
// one reads a socket option the safe crates lack (`identity::so_peerpidfd`).
#![deny(unsafe_code)]

mod a11y;
mod aids;
mod background_effect;
mod bell;
mod bindings;
mod blur;
mod capture;
mod clipboard;
mod constraints;
mod cursor;
mod decoration;
mod dnd;
mod dock_overlap;
mod drm_lease;
mod eis;
mod focus_theme;
mod foreign;
// The protocol fuzz target's entry (issue #1172), for athanor-fuzz-entries.
#[cfg(feature = "fuzz")]
pub mod fuzz;
mod gestures;
mod grabs;
mod greeter_mode;
mod handlers;
mod headless;
mod identity;
mod idle_inhibit;
mod input;
mod input_method;
mod input_settings;
mod keyboard_group;
mod keyboard_monitor;
mod layer;
mod lock;
mod look;
mod magnifier_settings;
mod marks;
mod material;
mod origin;
mod output_management;
mod output_power;
mod output_state;
mod pacing;
// The readers of the files Settings writes (issue #2070), for athanor-fuzz-entries.
#[cfg(feature = "fuzz")]
pub mod readers;
mod ready;
mod reveal;

mod session_calls;
mod shutdown;
mod state;
mod tablet;
mod tearing;
mod tiling;
mod toplevel_drag;
mod toplevel_icon;
mod toplevel_state;
mod toplevel_tag;
mod touch;
mod touchpad_switch;
mod udev;
mod user_bindings;
mod window_settings;
mod winit;
mod wl_drm;
mod workspace;
mod workspace_manager;
mod workspace_tiling;
mod xkb_config;
mod xwayland;

use headless::VirtualOutput;
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_server::Display;
use state::State;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub type Error = Box<dyn std::error::Error>;

const USAGE: &str = "usage: athanor-sulphur [--scale <factor>]\n       \
    athanor-sulphur --headless [--render-node <path>] [--output <width>x<height>[@<scale>]]...\n       \
    athanor-sulphur --drm\n       \
    athanor-sulphur --greeter <absolute program path>";

/// How the compositor runs, from its arguments.
#[derive(Debug, PartialEq)]
enum Options {
    /// In a window of a parent compositor, its output at `scale`.
    Nested { scale: f64 },
    /// On virtual outputs, drawn on a render node or, without one, on the CPU.
    Headless {
        node: Option<PathBuf>,
        outputs: Vec<VirtualOutput>,
    },
    /// On the monitors of the seat's primary GPU, in a session of the seat.
    Drm,
    /// As `Drm`, in the greeter's mode, which serves one client and starts `program`
    /// (doc_own_stack.md OS21).
    Greeter { program: PathBuf },
}

/// What `run` and the DRM backend start besides the backend and the socket, each when the
/// plan of the compositor's mode names it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    /// The readers of the user's files and state, each with its watch.
    XkbConfig,
    MagnifierSettings,
    FocusTheme,
    InputSettings,
    WindowSettings,
    UserBindings,
    /// The output configuration kept across a restart (ADR-0159), read and written.
    OutputState,
    /// `identity::ALLOW_LIST`, read once.
    AllowList,
    /// The origin check of the allow-list's lines (OS4, #1560).
    Origin,
    /// The session-bus worker of the key bindings (DRM only).
    SessionCalls,
    /// Orca's keyboard monitor (DRM and headless).
    KeyboardMonitor,
    /// The EIS socket of the RemoteDesktop portal (DRM only).
    Eis,
    /// xwayland-satellite's display, when it is installed.
    X11,
    /// The readiness of a notify unit, with `WAYLAND_DISPLAY` to its user manager.
    Ready,
    /// The pings of a unit's watchdog.
    Watchdog,
}

/// Everything, in the session.
const SESSION: &[Part] = &[
    Part::XkbConfig,
    Part::MagnifierSettings,
    Part::FocusTheme,
    Part::InputSettings,
    Part::WindowSettings,
    Part::UserBindings,
    Part::OutputState,
    Part::AllowList,
    Part::Origin,
    Part::SessionCalls,
    Part::KeyboardMonitor,
    Part::Eis,
    Part::X11,
    Part::Ready,
    Part::Watchdog,
];

/// What the compositor starts in `options`' mode: nothing in the greeter's (OS21, what the
/// mode does not start), all of it otherwise.
fn plan(options: &Options) -> &'static [Part] {
    match options {
        Options::Greeter { .. } => &[],
        _ => SESSION,
    }
}

/// A scale from 1 to 4.
fn factor(value: &str) -> Result<f64, Error> {
    value
        .parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && (1.0..=4.0).contains(s))
        .ok_or_else(|| format!("{value}: a scale from 1 to 4").into())
}

/// `<width>x<height>[@<scale>]`, each side from 1 to 16384 pixels.
fn virtual_output(value: &str) -> Result<VirtualOutput, Error> {
    let (size, scale) = match value.split_once('@') {
        Some((size, scale)) => (size, factor(scale)?),
        None => (value, 1.0),
    };
    let side = |s: &str| {
        s.parse::<i32>()
            .ok()
            .filter(|n| (1..=16_384).contains(n))
            .ok_or_else(|| format!("--output {value}: <width>x<height>[@<scale>]"))
    };
    let (width, height) = size
        .split_once('x')
        .ok_or_else(|| format!("--output {value}: <width>x<height>[@<scale>]"))?;
    Ok(VirtualOutput {
        width: side(width)?,
        height: side(height)?,
        scale,
    })
}

/// The text of an argument value: only `--render-node` keeps the bytes it was given.
fn text(value: OsString) -> Result<String, Error> {
    value
        .into_string()
        .map_err(|value| format!("{value:?} is not UTF-8\n{USAGE}").into())
}

fn options(mut args: impl Iterator<Item = OsString>) -> Result<Options, Error> {
    let (mut headless, mut drm, mut scale, mut node, mut outputs) =
        (false, false, None, None, Vec::new());
    let mut programs = Vec::new();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{} needs a value\n{USAGE}", arg.to_string_lossy()))
        };
        match arg.to_str().unwrap_or_default() {
            "--headless" => headless = true,
            "--drm" => drm = true,
            "--scale" => scale = Some(factor(&text(value()?)?)?),
            "--render-node" => node = Some(PathBuf::from(value()?)),
            "--output" => outputs.push(virtual_output(&text(value()?)?)?),
            "--greeter" => programs.push(PathBuf::from(value()?)),
            // The greeter's program, after `--greeter`'s own: refused below.
            _ if !programs.is_empty() && !arg.as_encoded_bytes().starts_with(b"-") => {
                programs.push(PathBuf::from(arg.clone()))
            }
            _ => return Err(format!("unknown argument {}\n{USAGE}", arg.to_string_lossy()).into()),
        }
    }
    if !programs.is_empty() {
        let others = headless || drm || scale.is_some() || node.is_some() || !outputs.is_empty();
        return match &programs[..] {
            [program] if !others && program.is_absolute() => Ok(Options::Greeter {
                program: program.clone(),
            }),
            _ => Err(format!(
                "--greeter takes one program, by its absolute path, and no other option\n{USAGE}"
            )
            .into()),
        };
    }
    match (headless, scale) {
        (false, None) if drm && node.is_none() && outputs.is_empty() => Ok(Options::Drm),
        (false, scale) if !drm && node.is_none() && outputs.is_empty() => Ok(Options::Nested {
            scale: scale.unwrap_or(1.0),
        }),
        (true, None) if !drm => {
            if outputs.is_empty() {
                outputs.push(VirtualOutput {
                    width: 1920,
                    height: 1080,
                    scale: 1.0,
                });
            }
            Ok(Options::Headless { node, outputs })
        }
        _ => Err(format!(
            "--scale is for the nested compositor, --render-node and --output for --headless, \
             --drm takes no other option\n{USAGE}"
        )
        .into()),
    }
}

/// Raises the soft limit on open files to the hard one. The 1024 that login and user managers
/// give is for programs that use `select`; every buffer pool of every client is a file here, and
/// past the limit the compositor could accept no connection. The programs it starts inherit it.
fn raise_open_files() {
    use smithay::reexports::rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
    let limit = getrlimit(Resource::Nofile);
    let raised = Rlimit {
        current: limit.maximum,
        maximum: limit.maximum,
    };
    if let Err(error) = setrlimit(Resource::Nofile, raised) {
        tracing::warn!(%error, ?limit, "the limit on open files stays");
    }
}

/// Runs the compositor as its arguments say, until SIGTERM, SIGINT or a fatal error.
pub fn run() -> Result<(), Error> {
    let options = options(std::env::args_os().skip(1))?;
    // The greeter's mode reads its own scope before anything else, and fails closed without
    // one (doc_own_stack.md decision 41): no backend, no socket, no program.
    let greeter = match &options {
        Options::Greeter { .. } => {
            let pid = i32::try_from(std::process::id())?;
            let uid = smithay::reexports::rustix::process::getuid().as_raw();
            Some(greeter_mode::Greeter::read(&identity::Proc, pid, uid)?)
        }
        _ => None,
    };
    raise_open_files();
    let plan = plan(&options);
    let mut event_loop: EventLoop<State> = EventLoop::try_new()?;
    // First, before any thread: see `shutdown::watch`.
    let signals = shutdown::watch(&event_loop)?;
    let display: Display<State> = Display::new()?;
    let mut state = match &options {
        Options::Nested { scale } => winit::start(&mut event_loop, display, *scale)?,
        Options::Headless { node, outputs } => {
            let mut state = headless::start(&mut event_loop, display, node.as_deref(), outputs)?;
            // Here, not in `headless::start`, which the fixture tests call too: only the binary
            // owns `org.freedesktop.a11y.Manager`, so that the shell rig's Orca walks reach Orca.
            if plan.contains(&Part::KeyboardMonitor) {
                state.keyboard_monitor.events = keyboard_monitor::start(&event_loop.handle());
            }
            state
        }
        Options::Drm | Options::Greeter { .. } => udev::start(&mut event_loop, display, plan)?,
    };
    // Before the socket listens: every connection is the mode's to admit.
    state.greeter = greeter;
    let handle = event_loop.handle();
    // The layouts of the file before the first client, which never sees the environment's.
    if plan.contains(&Part::XkbConfig) {
        xkb_config::start(&mut state, &handle);
    }
    // The magnifier's behaviour (AX10).
    if plan.contains(&Part::MagnifierSettings) {
        magnifier_settings::start(&mut state, &handle);
    }
    // The theme of the focus outline (`doc_own_stack.md` decision 31).
    if plan.contains(&Part::FocusTheme) {
        focus_theme::start(&mut state, &handle);
    }
    // The user's input settings, and Num Lock at the start (`doc_own_stack.md` decision 38).
    if plan.contains(&Part::InputSettings) {
        input_settings::start(&mut state, &handle);
    }
    // The user's window settings: the active window's hint (decision 38).
    if plan.contains(&Part::WindowSettings) {
        window_settings::start(&mut state, &handle);
    }
    if plan.contains(&Part::UserBindings) {
        user_bindings::start(&mut state, &handle);
    }
    // The outputs as they were last applied to this set of monitors, before the first client.
    if plan.contains(&Part::OutputState) {
        output_state::start(&mut state);
    }
    // The workspace slide's direction, read from the bar's catalog before the first frame.
    workspace::slide::settle_direction();
    if plan.contains(&Part::AllowList) {
        state.allow_list = identity::AllowList::load(Path::new(identity::ALLOW_LIST));
    }
    // The origin check of the allow-list, before the first client (OS4, #1560).
    if plan.contains(&Part::Origin) {
        state.origin = Some(origin::start(&handle, origin::ask, State::checked)?);
    }
    let socket = state::listen(&handle)?;
    // Under the user manager, as `athanor-sulphur.service` runs it, the satellite gets a
    // scope of its own (OS4).
    let managed = std::env::var_os("NOTIFY_SOCKET").is_some();
    let x11 = if !plan.contains(&Part::X11) {
        None
    } else if Path::new(xwayland::SATELLITE).exists() {
        let program = PathBuf::from(xwayland::SATELLITE);
        let started = std::env::var_os("XDG_RUNTIME_DIR")
            .ok_or_else(|| Error::from("XDG_RUNTIME_DIR is not set"))
            .and_then(|runtime| {
                let (tmp, runtime) = (Path::new("/tmp"), Path::new(&runtime));
                xwayland::start(&mut state, tmp, runtime, program, managed)
            });
        match started {
            Ok(display) => Some(display),
            Err(error) => {
                tracing::warn!(%error, "no X11 display: X11 applications cannot start");
                None
            }
        }
    } else {
        tracing::info!("xwayland-satellite is not installed: no X11 display");
        None
    };
    // The program once the socket listens, with `WAYLAND_DISPLAY` naming it.
    if let Options::Greeter { program } = &options {
        greeter_mode::start(&mut state, || {
            greeter_mode::command(program, &socket).spawn()
        })?;
    }
    tracing::info!(?socket, ?x11, ?options, "listening");
    if plan.contains(&Part::Ready) {
        ready::announce(&socket, x11)?;
    }
    if plan.contains(&Part::Watchdog) {
        ready::watchdog(&handle)?;
    }
    let ran = event_loop.run(None, &mut state, after_dispatch);
    // From here a second SIGTERM or SIGINT takes the default action: see `shutdown::watch`.
    event_loop.handle().remove(signals);
    ran?;
    if let Some(reason) = state.fatal.take() {
        return Err(reason.into());
    }
    match state.greeter.as_mut() {
        Some(greeter) => greeter_mode::exit(greeter.ended.take()),
        None => Ok(()),
    }
}

/// Ends every iteration of the event loop: the inhibition follows what the iteration changed,
/// then every client is flushed. Events sent from a timer, as `idled` from Smithay's idle
/// notification and the `resumed` an inhibition sends, are only queued, and on the DRM backend
/// nothing else flushes them while no client writes and nothing draws (#2003, #2005).
fn after_dispatch(state: &mut State) {
    state.refresh_idle_inhibit();
    if let Err(error) = state.display_handle.flush_clients() {
        tracing::warn!(%error, "the clients could not be flushed");
    }
}

// Test-only code comes last: `verify.py panics` stops reading a file where it begins.
#[cfg(test)]
mod fixture;

#[cfg(test)]
mod tests {
    use super::{options, Options, VirtualOutput};
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;

    fn parse(args: &[&str]) -> Result<Options, String> {
        options(args.iter().map(OsString::from)).map_err(|e| e.to_string())
    }

    #[test]
    fn the_soft_limit_on_open_files_is_the_hard_one() {
        use smithay::reexports::rustix::process::{getrlimit, Resource};
        super::raise_open_files();
        let limit = getrlimit(Resource::Nofile);
        assert_eq!(limit.current, limit.maximum);
    }

    #[test]
    fn the_scale_is_one_by_default_and_bounded() {
        assert_eq!(parse(&[]), Ok(Options::Nested { scale: 1.0 }));
        assert_eq!(
            parse(&["--scale", "1.5"]),
            Ok(Options::Nested { scale: 1.5 })
        );
        for bad in ["0", "0.5", "-1", "NaN", "inf", "5", "x"] {
            assert!(parse(&["--scale", bad]).is_err(), "{bad}");
        }
        assert!(parse(&["--scale"]).is_err());
        assert!(parse(&["--other"]).is_err());
    }

    #[test]
    fn a_render_node_keeps_the_bytes_it_was_given() {
        let node = OsString::from_vec(b"/dev/dri/render\xffD128".to_vec());
        let args = ["--headless", "--render-node"]
            .map(OsString::from)
            .into_iter()
            .chain([node.clone()]);
        assert_eq!(
            options(args).map_err(|e| e.to_string()),
            Ok(Options::Headless {
                node: Some(PathBuf::from(node)),
                outputs: vec![VirtualOutput {
                    width: 1920,
                    height: 1080,
                    scale: 1.0
                }]
            })
        );
    }

    #[test]
    fn headless_takes_a_node_and_outputs_and_nothing_nested() {
        let output = |width, height, scale| VirtualOutput {
            width,
            height,
            scale,
        };
        assert_eq!(
            parse(&["--headless"]),
            Ok(Options::Headless {
                node: None,
                outputs: vec![output(1920, 1080, 1.0)]
            })
        );
        assert_eq!(
            parse(&[
                "--headless",
                "--render-node",
                "/dev/dri/renderD128",
                "--output",
                "1280x800",
                "--output",
                "800x600@1.5"
            ]),
            Ok(Options::Headless {
                node: Some(PathBuf::from("/dev/dri/renderD128")),
                outputs: vec![output(1280, 800, 1.0), output(800, 600, 1.5)]
            })
        );
        for bad in ["0x600", "800x", "800", "800x600@5", "99999x10", "x600@1"] {
            assert!(parse(&["--headless", "--output", bad]).is_err(), "{bad}");
        }
        assert!(parse(&["--headless", "--scale", "2"]).is_err());
        assert!(parse(&["--output", "800x600"]).is_err());
        assert!(parse(&["--render-node", "/dev/dri/renderD128"]).is_err());
    }

    #[test]
    fn greeter_options_one_absolute_program_and_nothing_else() {
        let program = "/usr/libexec/athanor-greeter-client";
        assert_eq!(
            parse(&["--greeter", program]),
            Ok(Options::Greeter {
                program: PathBuf::from(program)
            })
        );
        for refused in [
            &["--greeter"][..],
            &["--greeter", program, "/usr/bin/other"],
            &["--greeter", program, "--greeter", program],
            &["--greeter", "athanor-greeter-client"],
            &["--greeter", "./athanor-greeter-client"],
            &["--greeter", program, "--drm"],
            &["--drm", "--greeter", program],
            &["--greeter", program, "--headless"],
            &["--greeter", program, "--scale", "2"],
            &["--greeter", program, "--output", "800x600"],
            &["--greeter", program, "--render-node", "/dev/dri/renderD128"],
            &["/usr/bin/other", "--greeter", program],
        ] {
            let error = parse(refused).expect_err("refused");
            assert!(error.ends_with(super::USAGE), "{refused:?}: {error}");
        }
        assert!(super::USAGE.contains("--greeter <absolute program path>"));
    }

    /// The greeter's mode starts nothing of the session (OS21, what the mode does not start);
    /// the session, every mode but the greeter's, starts all of it.
    #[test]
    fn greeter_start_plan_starts_nothing_of_the_session() {
        use super::{plan, Part, SESSION};
        let greeter = Options::Greeter {
            program: PathBuf::from("/usr/libexec/athanor-greeter-client"),
        };
        for part in [
            Part::Origin,
            Part::SessionCalls,
            Part::KeyboardMonitor,
            Part::Eis,
            Part::X11,
            Part::Ready,
            Part::Watchdog,
            Part::XkbConfig,
            Part::InputSettings,
            Part::WindowSettings,
            Part::UserBindings,
            Part::OutputState,
            Part::FocusTheme,
            Part::MagnifierSettings,
            Part::AllowList,
        ] {
            assert!(
                !plan(&greeter).contains(&part),
                "{part:?} in the greeter's mode"
            );
            for session in [Options::Drm, Options::Nested { scale: 1.0 }] {
                assert!(
                    plan(&session).contains(&part),
                    "{part:?} not in {session:?}"
                );
            }
        }
        assert_eq!(SESSION.len(), 15);
    }

    #[test]
    fn drm_takes_no_other_option() {
        assert_eq!(parse(&["--drm"]), Ok(Options::Drm));
        for other in [
            &["--drm", "--headless"][..],
            &["--drm", "--scale", "2"],
            &["--drm", "--output", "800x600"],
            &["--drm", "--render-node", "/dev/dri/renderD128"],
        ] {
            assert!(parse(other).is_err(), "{other:?}");
        }
    }
}
