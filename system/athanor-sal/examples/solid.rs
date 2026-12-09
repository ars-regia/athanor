//! A solid-colour layer surface on each output, as the polkit agent dims them
//! (doc_lock_and_prompts.md LP11): anchored on all four edges, an exclusive zone of -1, no
//! keyboard and an empty input region, on the bottom layer, which athanor-sulphur grants every
//! client. A line on its input closes every surface open with `Shell::close`; each surface the
//! driver reports closed through `Application::closed` prints `closed <id>`. The rig's check of
//! the solid layer surface (`toolkit_solid_check.py`).

use athanor_sal::driver::{self, Anchor, Application, Layer, LayerOptions, Shell};
use athanor_sal::{Event, Rgba, SurfaceId};
use smithay_client_toolkit::reexports::calloop::ping::make_ping;
use std::io::BufRead;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The namespace of the surfaces.
const SOLID: &str = "athanor-sal-solid";
/// Three distinct channels at half opacity, so that the check sees a swap or a wrong product.
const COLOUR: Rgba = Rgba([0x81, 0x3d, 0x9c, 0x80]);

struct Solids {
    /// The outputs given a surface, by name: one closed is not opened again.
    named: Vec<String>,
    /// The surfaces open.
    open: Vec<SurfaceId>,
    /// A line came on the input: close them.
    close: Arc<AtomicBool>,
}

impl Application for Solids {
    fn turn(&mut self, shell: &mut Shell) {
        if self.close.swap(false, Ordering::Relaxed) {
            for id in self.open.drain(..) {
                shell.close(id);
            }
        }
        let new: Vec<String> = shell
            .outputs()
            .filter_map(|o| o.name.clone())
            .filter(|name| !self.named.contains(name))
            .collect();
        for name in new {
            let mut options = LayerOptions::new(Layer::Bottom);
            options.namespace = SOLID.into();
            options.anchor = Anchor::all();
            options.exclusive_zone = -1;
            options.input_region = Some(Vec::new());
            match shell.open_solid_layer(COLOUR, options, Some(&name)) {
                Ok(id) => self.open.push(id),
                Err(error) => return shell.fail(error),
            }
            self.named.push(name);
        }
    }

    fn closed(&mut self, _: &mut Shell, surface: SurfaceId) {
        self.open.retain(|&id| id != surface);
        println!("closed {surface:?}");
    }

    fn event(&mut self, _: &mut Shell, _: SurfaceId, _: Event) {}
}

fn main() -> ExitCode {
    let close = Arc::new(AtomicBool::new(false));
    let result = make_ping().map_err(Into::into).and_then(|(ping, source)| {
        let read = Arc::clone(&close);
        // The reader wakes the event loop for each line; at the end of its input it stops.
        std::thread::spawn(move || {
            for _ in std::io::stdin().lock().lines().map_while(Result::ok) {
                read.store(true, Ordering::Relaxed);
                ping.ping();
            }
        });
        let solids = Solids {
            named: Vec::new(),
            open: Vec::new(),
            close,
        };
        driver::run_with(solids, source)
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("athanor-sal-solid: {error}");
            ExitCode::FAILURE
        }
    }
}
