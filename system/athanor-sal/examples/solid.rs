//! A solid-colour layer surface on each output, as the polkit agent dims them
//! (doc_lock_and_prompts.md LP11): anchored on all four edges, an exclusive zone of -1, no
//! keyboard and an empty input region, on the bottom layer, which athanor-sulphur grants every
//! client. The rig's check of the solid layer surface (`toolkit_solid_check.py`).

use athanor_sal::driver::{self, Anchor, Application, Layer, LayerOptions, Shell};
use athanor_sal::{Event, Rgba, SurfaceId};
use std::process::ExitCode;

/// The namespace of the surfaces.
const SOLID: &str = "athanor-sal-solid";
/// Three distinct channels at half opacity, so that the check sees a swap or a wrong product.
const COLOUR: Rgba = Rgba([0x81, 0x3d, 0x9c, 0x80]);

/// The outputs given a surface, by name.
struct Solids(Vec<String>);

impl Application for Solids {
    fn turn(&mut self, shell: &mut Shell) {
        let new: Vec<String> = shell
            .outputs()
            .filter_map(|o| o.name.clone())
            .filter(|name| !self.0.contains(name))
            .collect();
        for name in new {
            let mut options = LayerOptions::new(Layer::Bottom);
            options.namespace = SOLID.into();
            options.anchor = Anchor::all();
            options.exclusive_zone = -1;
            options.input_region = Some(Vec::new());
            if let Err(error) = shell.open_solid_layer(COLOUR, options, Some(&name)) {
                return shell.fail(error);
            }
            self.0.push(name);
        }
    }

    fn event(&mut self, _: &mut Shell, _: SurfaceId, _: Event) {}
}

fn main() -> ExitCode {
    match driver::run(Solids(Vec::new())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("athanor-sal-solid: {error}");
            ExitCode::FAILURE
        }
    }
}
