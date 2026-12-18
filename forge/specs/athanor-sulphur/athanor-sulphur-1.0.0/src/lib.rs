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
mod eis;
mod drm_lease;
mod focus_theme;
mod foreign;
// The protocol fuzz target's entry (issue #1172), for athanor-fuzz-entries.
#[cfg(feature = "fuzz")]
pub mod fuzz;
mod gestures;
mod grabs;
mod handlers;
mod headless;
mod identity;
mod idle_inhibit;
mod input;
mod input_method;
mod input_settings;
mod keyboard_monitor;
mod keyboard_group;
mod layer;
mod lock;
mod look;
mod marks;
mod material;
mod origin;
mod output_management;
mod output_power;
mod pacing;
mod ready;
mod reveal;
mod screen_filter;
mod session_calls;
mod shutdown;
mod state;
mod tablet;
mod tearing;
mod tiling;
mod touchpad_switch;
mod toplevel_drag;
mod toplevel_icon;
mod toplevel_tag;
mod toplevel_state;
mod touch;
mod xkb_config;
mod udev;
mod user_bindings;
mod window_settings;
mod winit;
mod wl_drm;
mod workspace;
mod workspace_manager;
mod workspace_tiling;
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
    athanor-sulphur --drm";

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
            _ => {
                return Err(format!("unknown argument {}\n{USAGE}", arg.to_string_lossy()).into())
            }
        }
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

/// Runs the compositor as its arguments say, until SIGTERM, SIGINT or a fatal error.
pub fn run() -> Result<(), Error> {
    let options = options(std::env::args_os().skip(1))?;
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
            state.keyboard_monitor.events = keyboard_monitor::start(&event_loop.handle());
            state
        }
        Options::Drm => udev::start(&mut event_loop, display)?,
    };
    // The layouts of the file before the first client, which never sees the environment's.
    xkb_config::start(&mut state, &event_loop.handle());
    // The colour filter of cosmic-comp's session, on from the first frame (AX10).
    screen_filter::start(&mut state, &event_loop.handle());
    // The theme of the focus outline (`doc_own_stack.md` decision 31).
    focus_theme::start(&mut state, &event_loop.handle());
    // The user's input settings, and Num Lock at the start (`doc_own_stack.md` decision 38).
    input_settings::start(&mut state, &event_loop.handle());
    // The user's window settings: the active window's hint (decision 38).
    window_settings::start(&mut state, &event_loop.handle());
    user_bindings::start(&mut state, &event_loop.handle());
    // The workspace slide's direction, read from the bar's catalog before the first frame.
    workspace::slide::settle_direction();
    // The origin check of the allow-list, before the first client (OS4, #1560).
    state.origin = Some(origin::start(&event_loop.handle(), origin::ask, State::checked)?);
    let socket = state::listen(&event_loop.handle())?;
    // Under the user manager, as `athanor-sulphur.service` runs it, the satellite gets a
    // scope of its own (OS4).
    let managed = std::env::var_os("NOTIFY_SOCKET").is_some();
    let x11 = if Path::new(xwayland::SATELLITE).exists() {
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
    tracing::info!(?socket, ?x11, ?options, "listening");
    ready::announce(&socket, x11)?;
    ready::watchdog(&event_loop.handle())?;
    let ran = event_loop.run(None, &mut state, after_dispatch);
    // From here a second SIGTERM or SIGINT takes the default action: see `shutdown::watch`.
    event_loop.handle().remove(signals);
    ran?;
    match state.fatal.take() {
        Some(reason) => Err(reason.into()),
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
        let args = ["--headless", "--render-node"].map(OsString::from).into_iter().chain([node.clone()]);
        assert_eq!(
            options(args).map_err(|e| e.to_string()),
            Ok(Options::Headless {
                node: Some(PathBuf::from(node)),
                outputs: vec![VirtualOutput { width: 1920, height: 1080, scale: 1.0 }]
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
