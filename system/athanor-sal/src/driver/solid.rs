//! Solid-colour layer surfaces ([`Shell::open_solid_layer`]): one pixel of
//! `wp_single_pixel_buffer_v1`, which `wp_viewporter` scales to the size the compositor
//! configures. No widgets, no renderer and no shared memory: what one costs does not grow with
//! the output's resolution, nor with the number of outputs.

use super::{require_layer_shell, stretched, App, LayerOptions, Scaling, Shell, SurfaceId};
use crate::render::Error;
use crate::theme::Rgba;
use smithay_client_toolkit::compositor::Region;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::reexports::protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::{
    self, WpSinglePixelBufferManagerV1,
};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::wp_viewport::WpViewport;
use smithay_client_toolkit::shell::wlr_layer::{KeyboardInteractivity, LayerSurface};
use smithay_client_toolkit::shell::WaylandSurface;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::{wl_buffer, wl_output, wl_surface};
use wayland_client::{Connection, QueueHandle};

/// The solid layer surfaces open, and the compositor's single-pixel buffer global.
pub(super) struct Solids {
    manager: Option<WpSinglePixelBufferManagerV1>,
    open: Vec<Solid>,
}

/// One solid layer surface.
struct Solid {
    id: SurfaceId,
    /// Dropped after `drop` below: it destroys the role, then the wl_surface.
    layer: LayerSurface,
    viewport: WpViewport,
    buffer: wl_buffer::WlBuffer,
    output: Option<wl_output::WlOutput>,
}

impl Drop for Solid {
    fn drop(&mut self) {
        self.viewport.destroy();
        // Allowed while attached: a single-pixel buffer has no storage the compositor could
        // still be reading.
        self.buffer.destroy();
    }
}

impl Solids {
    /// Binds `wp_single_pixel_buffer_manager_v1`, optional: without it,
    /// [`Shell::open_solid_layer`] is refused.
    pub(super) fn bind(globals: &GlobalList, qh: &QueueHandle<App>) -> Self {
        Self {
            manager: globals.bind(qh, 1..=1, Pixel).ok(),
            open: Vec::new(),
        }
    }

    /// Closes `id`, if it is a solid layer surface.
    pub(super) fn close(&mut self, id: SurfaceId) {
        self.open.retain(|s| s.id != id);
    }

    /// Shows the solid layer surface of `wl`, if it is one, at the logical `size` its configure
    /// gave: whether it is one. A size of 0 along an axis is logged and changes nothing: a
    /// surface not yet shown stays unmapped until a configure with a size.
    pub(super) fn configure(
        &self,
        wl: &wl_surface::WlSurface,
        (width, height): (u32, u32),
    ) -> bool {
        let Some(solid) = self.open.iter().find(|s| s.layer.wl_surface() == wl) else {
            return false;
        };
        // Anchored on all four edges, it takes the output's size: 0 is the compositor's error,
        // and wp_viewport.set_destination refuses it.
        match (i32::try_from(width), i32::try_from(height)) {
            (Ok(w), Ok(h)) if w > 0 && h > 0 => {
                solid.viewport.set_destination(w, h);
                wl.attach(Some(&solid.buffer), 0, 0);
                wl.damage_buffer(0, 0, 1, 1);
                wl.commit();
            }
            _ => eprintln!(
                "athanor-sal: solid layer {:?} configured at {width}x{height}: not shown",
                solid.id
            ),
        }
        true
    }

    /// Closes the solid layer surface of `wl`, which the compositor closed: its id, if it was one.
    pub(super) fn closed(&mut self, wl: &wl_surface::WlSurface) -> Option<SurfaceId> {
        let at = self.open.iter().position(|s| s.layer.wl_surface() == wl)?;
        Some(self.open.remove(at).id)
    }

    /// Closes the solid layer surfaces of `output`, which left: their ids.
    pub(super) fn left(&mut self, output: &wl_output::WlOutput) -> Vec<SurfaceId> {
        let (gone, kept) = std::mem::take(&mut self.open)
            .into_iter()
            .partition(|s| s.output.as_ref() == Some(output));
        self.open = kept;
        gone.iter().map(|s: &Solid| s.id).collect()
    }
}

impl Shell {
    /// Opens a layer surface that shows `colour` and nothing else, on the output named `output`
    /// as [`Shell::open_layer`] takes it: a dimmed overlay, say. It has the layer, namespace,
    /// margin, exclusive zone and input region of `options`, and fills what the compositor
    /// configures. One pixel of `wp_single_pixel_buffer_v1` scaled by `wp_viewporter` shows it,
    /// so it costs the same memory at any size, on any number of outputs.
    ///
    /// It has no widgets: [`Shell::ui`] is `None` for it and [`Shell::surfaces`] does not list
    /// it, and of the requests on a surface only [`Shell::close`] applies.
    /// [`super::Application::closed`] tells when the compositor closed it or its output left.
    /// The pointer over its input region reaches no widget: an empty region lets it through to
    /// what lies below.
    ///
    /// Refused, with nothing sent: an anchor that is not on all four edges, as the surface takes
    /// the size the compositor configures; a keyboard other than none, as no widget would take
    /// the keys; an output not announced; and without `zwlr_layer_shell_v1`,
    /// `wp_single_pixel_buffer_manager_v1` or `wp_viewporter`, where the caller may open a
    /// [`crate::Ui`] of the colour with [`Shell::open_layer`], whose buffer grows with the
    /// surface.
    pub fn open_solid_layer(
        &mut self,
        colour: Rgba,
        options: LayerOptions,
        output: Option<&str>,
    ) -> Result<SurfaceId, Error> {
        if stretched(options.anchor) != (true, true) {
            return Err("a solid layer is anchored on all four edges".into());
        }
        if options.keyboard != KeyboardInteractivity::None {
            return Err("a solid layer takes no keyboard".into());
        }
        let output = self.output_named(output)?;
        let layer_shell = require_layer_shell(self.layer_shell.as_ref())?;
        let manager = self.solids.manager.as_ref().ok_or(
            "no solid layer: the compositor does not offer wp_single_pixel_buffer_manager_v1",
        )?;
        let viewporter = self
            .viewporter
            .as_ref()
            .ok_or("no solid layer: the compositor does not offer wp_viewporter")?;
        let next = self.next.checked_add(1).ok_or("no surface id left")?;
        let region = Self::region(&self.compositor, options.input_region.as_deref())?;
        let id = SurfaceId(std::mem::replace(&mut self.next, next));

        let qh = &self.qh;
        let wl = self.compositor.create_surface(qh);
        let viewport = viewporter.get_viewport(&wl, qh, Scaling);
        let layer = layer_shell.create_layer_surface(
            qh,
            wl,
            options.layer,
            Some(options.namespace),
            output.as_ref(),
        );
        layer.set_anchor(options.anchor);
        let [top, right, bottom, left] = options.margin;
        layer.set_margin(top, right, bottom, left);
        layer.set_exclusive_zone(options.exclusive_zone);
        layer.set_keyboard_interactivity(options.keyboard);
        layer
            .wl_surface()
            .set_input_region(region.as_ref().map(Region::wl_region));
        let [r, g, b, a] = premultiplied(colour);
        let buffer = manager.create_u32_rgba_buffer(r, g, b, a, qh, Pixel);
        // The first commit has no buffer: the compositor answers with the configure that shows it.
        layer.commit();
        self.solids.open.push(Solid {
            id,
            layer,
            viewport,
            buffer,
            output,
        });
        Ok(id)
    }
}

/// `colour`, in straight alpha, as `wp_single_pixel_buffer_manager_v1.create_u32_rgba_buffer`
/// takes it: premultiplied, each channel scaled from 0..=255 to 0..=`u32::MAX`.
fn premultiplied(Rgba([r, g, b, a]): Rgba) -> [u32; 4] {
    // Exact: the product stays under 2^53, and the one division rounds once.
    let scaled = |channel: u8, by: u8| {
        (f64::from(channel) * f64::from(by) * f64::from(u32::MAX) / 65025.0).round() as u32
    };
    [scaled(r, a), scaled(g, a), scaled(b, a), scaled(a, u8::MAX)]
}

/// The user data of `wp_single_pixel_buffer_manager_v1` and of its buffers.
struct Pixel;

impl Dispatch2<WpSinglePixelBufferManagerV1, App> for Pixel {
    fn event(
        &self,
        _: &mut App,
        _: &WpSinglePixelBufferManagerV1,
        _: wp_single_pixel_buffer_manager_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<wl_buffer::WlBuffer, App> for Pixel {
    /// `release` asks nothing: the one buffer stays attached until the surface closes.
    fn event(
        &self,
        _: &mut App,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 255 scales to `u32::MAX`, and 128 to 128 * 0x0101_0101.
    const HALF: u32 = 2_155_905_152;

    #[test]
    fn opaque_white_is_every_channel_full() {
        assert_eq!(premultiplied(Rgba([255; 4])), [u32::MAX; 4]);
    }

    #[test]
    fn transparent_is_every_channel_empty() {
        assert_eq!(premultiplied(Rgba([255, 128, 64, 0])), [0; 4]);
    }

    #[test]
    fn the_colour_channels_are_premultiplied_and_alpha_is_not() {
        // round(c * 128 * u32::MAX / 255²) for c = 255, 128 and 64.
        assert_eq!(
            premultiplied(Rgba([255, 128, 64, 128])),
            [HALF, 1_082_179_841, 541_089_921, HALF]
        );
        assert_eq!(premultiplied(Rgba([0, 0, 0, 128])), [0, 0, 0, HALF]);
    }
}
