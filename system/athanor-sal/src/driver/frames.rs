//! The `wl_shm` buffers that the driver commits for the surfaces vello_cpu draws.

use smithay_client_toolkit::globals::ProvidesBoundGlobal;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use vello_cpu::PixmapMut;
use wayland_client::protocol::wl_shm;

use crate::render::{draw_laid_out, Error};
use crate::Ui;

/// The buffers a surface draws into, in a pool of its own that goes with the surface (LP15): two
/// at most, of the size last drawn, in a pool of exactly two frames that never grows. A buffer
/// the compositor released is drawn into again; a new size takes a new pool, and the old one goes.
#[derive(Default)]
pub(super) struct Frames {
    /// The pool, the width and height of its frames, and the buffers made in it.
    held: Option<(SlotPool, (i32, i32), Vec<Buffer>)>,
}

impl Frames {
    /// Whether a frame of `width` by `height` pixels can be drawn now: not while the
    /// compositor holds both buffers of that size. The `wl_buffer.release` of either wakes the
    /// driver's loop, which draws the surface then. A new size takes a new pool, and never waits.
    pub(super) fn ready(&mut self, (width, height): (u16, u16)) -> bool {
        let size = (i32::from(width), i32::from(height));
        self.held.as_mut().is_none_or(|(pool, held, buffers)| {
            *held != size
                || buffers.len() < 2
                || buffers.iter().any(|buffer| buffer.canvas(pool).is_some())
        })
    }

    /// A buffer of `width` by `height` pixels in ARGB8888 that the compositor does not hold, and
    /// its bytes, exactly a frame's. An error while the compositor holds both ([`Frames::ready`]).
    pub(super) fn free(
        &mut self,
        shm: &impl ProvidesBoundGlobal<wl_shm::WlShm, 1>,
        width: i32,
        height: i32,
    ) -> Result<(&Buffer, &mut [u8]), Error> {
        let stride = width.checked_mul(4).ok_or("a frame too wide")?;
        let frame = usize::try_from(stride)
            .ok()
            .zip(usize::try_from(height).ok())
            .and_then(|(stride, height)| stride.checked_mul(height))
            .ok_or("a frame of no size")?;
        if self
            .held
            .as_ref()
            .is_none_or(|(_, size, _)| *size != (width, height))
        {
            // The old pool goes first, so that the two never take memory together; a buffer of
            // it the compositor still holds is destroyed at its release, by sctk.
            self.held = None;
            // sctk rounds each buffer's slot up to 64 bytes.
            let pool = frame
                .checked_next_multiple_of(64)
                .and_then(|slot| slot.checked_mul(2))
                .ok_or("a frame too large")?;
            let pool = SlotPool::new(pool, shm)?;
            self.held = Some((pool, (width, height), Vec::new()));
        }
        let Some((pool, _, buffers)) = &mut self.held else {
            return Err("no pool for the frame".into());
        };
        let free = match buffers
            .iter()
            .position(|buffer| buffer.canvas(pool).is_some())
        {
            Some(free) => free,
            None if buffers.len() < 2 => {
                let (buffer, _) =
                    pool.create_buffer(width, height, stride, wl_shm::Format::Argb8888)?;
                buffers.push(buffer);
                buffers.len().saturating_sub(1)
            }
            None => return Err("the compositor holds both buffers".into()),
        };
        let buffer = buffers.get(free).ok_or("no free buffer")?;
        let canvas = buffer
            .canvas(pool)
            .ok_or("the compositor holds the buffer")?;
        Ok((
            buffer,
            canvas
                .get_mut(..frame)
                .ok_or("a buffer smaller than its frame")?,
        ))
    }
}

/// Draws `ui`, laid out at `scale` to `width` by `height` pixels, into `canvas`, a buffer of
/// exactly that size in ARGB8888, every pixel of which it writes.
pub(super) fn paint(
    ui: &mut Ui,
    scale: f32,
    (width, height): (u16, u16),
    canvas: &mut [u8],
) -> Result<(), Error> {
    let target = PixmapMut::new(width, height, canvas).ok_or("a buffer of another size")?;
    draw_laid_out(ui, scale, target)?;
    // vello_cpu writes premultiplied RGBA bytes; ARGB8888 is BGRA in memory.
    for pixel in canvas.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::tests::{message, word};
    use crate::driver::{new_app, App, Application, Event, Role, Shell, SurfaceId};
    use smithay_client_toolkit::reexports::calloop::{channel, EventLoop};
    use smithay_client_toolkit::registry::SimpleGlobal;
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use wayland_client::globals::registry_queue_init;
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Proxy};

    /// An application that opens nothing.
    struct Idle;

    impl Application for Idle {
        fn event(&mut self, _: &mut Shell, _: SurfaceId, _: Event) {}
    }

    /// A request the compositor read: its object, its opcode and its arguments, the file
    /// descriptors aside.
    type Request = (u32, u16, Vec<u8>);

    /// A compositor on `server` that offers wl_compositor, wl_shm (argb8888) and xdg_wm_base,
    /// configures a toplevel at its first commit, and releases a surface's buffer once a commit
    /// replaced it, at the next wl_display.sync, before answering it: as Sulphur releases at the
    /// commit, and the client reads the release later, so that a test holds both buffers until
    /// it reads. It returns the requests it read once the client closed the connection.
    fn compositor(
        mut server: UnixStream,
    ) -> std::thread::JoinHandle<std::io::Result<Vec<Request>>> {
        std::thread::spawn(move || {
            let mut requests = Vec::new();
            let (mut registry, mut wl_compositor, mut wm_base) = (0, 0, 0);
            // Each surface's buffer attached since its last commit, and the one it shows.
            let mut buffers: HashMap<u32, (u32, u32)> = HashMap::new();
            // The buffers replaced, released at the next wl_display.sync.
            let mut replaced = Vec::new();
            // Each xdg_surface's wl_surface, and each wl_surface's xdg_surface and toplevel.
            let mut xdg_surfaces: HashMap<u32, u32> = HashMap::new();
            let mut toplevels: HashMap<u32, (u32, u32)> = HashMap::new();
            loop {
                let mut header = [0; 8];
                match server.read_exact(&mut header) {
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                    read => read?,
                }
                let object = word(&header, 0).unwrap_or(0);
                let size_and_opcode = word(&header, 4).unwrap_or(0);
                let mut args = vec![0; ((size_and_opcode >> 16) as usize).saturating_sub(8)];
                server.read_exact(&mut args)?;
                let opcode = size_and_opcode as u16;
                let new_id = word(&args, 0).unwrap_or(0);
                let last = args.len().checked_sub(4).and_then(|at| word(&args, at));
                match (object, opcode) {
                    (1, 1) => {
                        registry = new_id;
                        let mut out = Vec::new();
                        for (name, interface, version) in [
                            (1u32, "wl_compositor", 4u32),
                            (2, "wl_shm", 1),
                            (3, "xdg_wm_base", 1),
                        ] {
                            let mut global = name.to_ne_bytes().to_vec();
                            global.extend(crate::driver::tests::string(interface));
                            global.extend_from_slice(&version.to_ne_bytes());
                            out.extend(message(new_id, 0, &global));
                        }
                        server.write_all(&out)?;
                    }
                    // wl_display.sync: wl_buffer.release of each buffer replaced, then
                    // wl_callback.done and wl_display.delete_id.
                    (1, 0) => {
                        let mut out = Vec::new();
                        for buffer in replaced.drain(..) {
                            out.extend(message(buffer, 0, &[]));
                        }
                        out.extend(message(new_id, 0, &0u32.to_ne_bytes()));
                        out.extend(message(1, 1, &new_id.to_ne_bytes()));
                        server.write_all(&out)?;
                    }
                    // wl_registry.bind: wl_compositor by name 1, wl_shm by name 2, which
                    // announces argb8888 (wl_shm.format 0), xdg_wm_base by name 3.
                    (object, 0) if object == registry => match word(&args, 0) {
                        Some(1) => wl_compositor = last.unwrap_or(0),
                        Some(2) => {
                            let shm = last.unwrap_or(0);
                            server.write_all(&message(shm, 0, &0u32.to_ne_bytes()))?;
                        }
                        Some(3) => wm_base = last.unwrap_or(0),
                        _ => {}
                    },
                    // wl_compositor.create_surface.
                    (object, 0) if wl_compositor != 0 && object == wl_compositor => {
                        buffers.insert(new_id, (0, 0));
                    }
                    // xdg_wm_base.get_xdg_surface, then xdg_surface.get_toplevel.
                    (object, 2) if wm_base != 0 && object == wm_base => {
                        xdg_surfaces.insert(new_id, word(&args, 4).unwrap_or(0));
                    }
                    (object, 1) if xdg_surfaces.contains_key(&object) => {
                        if let Some(&surface) = xdg_surfaces.get(&object) {
                            toplevels.insert(surface, (object, new_id));
                        }
                    }
                    // wl_surface.attach, then wl_surface.commit, which replaces the buffer shown
                    // and configures a toplevel not yet configured: xdg_toplevel.configure at the
                    // client's own size, with no state, then xdg_surface.configure.
                    (object, 1) if buffers.contains_key(&object) => {
                        if let Some(surface) = buffers.get_mut(&object) {
                            surface.0 = new_id;
                        }
                    }
                    (object, 6) if buffers.contains_key(&object) => {
                        if let Some((pending, shown)) = buffers.get_mut(&object) {
                            if *pending != 0 {
                                let old = std::mem::replace(shown, std::mem::take(pending));
                                if old != 0 && old != *shown {
                                    replaced.push(old);
                                }
                            }
                        }
                        if let Some((xdg_surface, toplevel)) = toplevels.remove(&object) {
                            let mut out = message(toplevel, 0, &[0u8; 12]);
                            out.extend(message(xdg_surface, 0, &1u32.to_ne_bytes()));
                            server.write_all(&out)?;
                        }
                    }
                    _ => {}
                }
                requests.push((object, opcode, args));
            }
            Ok(requests)
        })
    }

    /// A pool the client made, as the compositor saw it.
    struct Pool {
        id: u32,
        /// Its largest length, in bytes.
        bytes: u32,
        /// The width and height of each buffer made in it.
        buffers: Vec<(i32, i32)>,
        destroyed: bool,
        /// Every pool made before it was destroyed when it was made.
        alone: bool,
    }

    /// Draws a frame of `size` on `surface` as the driver does, unless the frames are not ready:
    /// whether it was committed.
    fn draw(
        frames: &mut Frames,
        shm: &SimpleGlobal<wl_shm::WlShm, 1>,
        surface: &WlSurface,
        (width, height): (i32, i32),
    ) -> Result<bool, Error> {
        if !frames.ready((u16::try_from(width)?, u16::try_from(height)?)) {
            return Ok(false);
        }
        let (buffer, canvas) = frames.free(shm, width, height)?;
        canvas.fill(0x5a);
        buffer.attach_to(surface)?;
        surface.commit();
        Ok(true)
    }

    /// The bytes of a frame of `width` by `height` in its slot, which sctk rounds up to 64.
    fn slot((width, height): (i32, i32)) -> u32 {
        ((width * height * 4) as u32).next_multiple_of(64)
    }

    /// LP15: a surface draws into two buffers at most, of its size, in a pool of two frames that
    /// never grows; it reuses the one the compositor released, waits while the compositor holds
    /// both, makes a new pool for a new size and destroys the old one, and destroys its pool when
    /// it goes.
    #[test]
    fn a_surface_draws_into_two_buffers_at_most_and_drops_its_pool_with_itself() -> Result<(), Error>
    {
        // Frames of 4K and of a size whose bytes are no multiple of 64.
        let (big, small) = ((3840, 2160), (33, 7));
        let (client, server) = UnixStream::pair()?;
        let thread = compositor(server);
        let conn = Connection::from_socket(client)?;
        let (globals, mut queue) = registry_queue_init(&conn)?;
        let qh = queue.handle();
        let event_loop = EventLoop::try_new()?;
        let (actions, _receiver) = channel::channel();
        let mut app = new_app(
            Box::new(Idle),
            &conn,
            &globals,
            &qh,
            event_loop.handle(),
            false,
            actions,
        )?;
        let wl_shm = SimpleGlobal::<wl_shm::WlShm, 1>::from_bound(app.shell.shm.bound_global()?);
        let surface = app.shell.compositor.create_surface(&qh);
        let mut frames = Frames::default();
        let mut committed = Vec::new();
        // Two frames before the compositor's events are read: both buffers are held, and the
        // third frame waits for a release; a frame of a new size does not, as it takes a pool
        // of its own.
        for size in [big, big, big, small] {
            committed.push(draw(&mut frames, &wl_shm, &surface, size)?);
        }
        assert_eq!(
            committed,
            [true, true, false, true],
            "a third buffer, or a new size waited"
        );
        // The release of each frame replaced, read before the next draw, as the frame
        // callback that follows it would be.
        for size in [small, small, small, small, small, big, big, big, big] {
            queue.roundtrip(&mut app)?;
            assert!(
                draw(&mut frames, &wl_shm, &surface, size)?,
                "a released buffer waited"
            );
        }
        drop(frames);
        conn.roundtrip()?;
        let shm = wl_shm.bound_global()?.id().protocol_id();
        drop((surface, wl_shm, app, event_loop, globals, qh, queue, conn));
        let requests = thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;

        let mut pools: Vec<Pool> = Vec::new();
        for (object, opcode, args) in &requests {
            let arg = |n: usize| word(args, n * 4).unwrap_or(0);
            if *object == shm && *opcode == 0 {
                let alone = pools.iter().all(|p| p.destroyed);
                pools.push(Pool {
                    id: arg(0),
                    bytes: arg(1),
                    buffers: Vec::new(),
                    destroyed: false,
                    alone,
                });
            } else if let Some(pool) = pools.iter_mut().find(|p| p.id == *object) {
                match opcode {
                    0 => pool.buffers.push((arg(2) as i32, arg(3) as i32)),
                    1 => pool.destroyed = true,
                    2 => pool.bytes = pool.bytes.max(arg(0)),
                    _ => {}
                }
            }
        }
        let made: Vec<_> = pools.iter().map(|p| p.buffers.clone()).collect();
        assert_eq!(
            made,
            [vec![big, big], vec![small, small], vec![big, big]],
            "the buffers made, by pool"
        );
        for pool in &pools {
            let frame = pool.buffers.first().copied().map_or(0, slot);
            assert_eq!(
                pool.bytes,
                2 * frame,
                "a pool of other than two frames: {:?}",
                pool.buffers
            );
            assert!(
                pool.destroyed,
                "a pool outlived its frames: {:?}",
                pool.buffers
            );
            assert!(
                pool.alone,
                "a pool made before the old one went: {:?}",
                pool.buffers
            );
        }
        Ok(())
    }

    /// LP15: the driver draws straight into the buffer, which held garbage, the pixels `render`
    /// draws, R and B swapped, the transparent ones included.
    #[test]
    fn a_surface_draws_into_its_buffer_the_pixels_render_draws() -> Result<(), Error> {
        for scale in [1.0, 2.0] {
            let theme = crate::Theme {
                background: crate::Rgba([0, 0, 0, 0]),
                ..crate::Theme::default()
            };
            let mut ui = Ui::new("Buffer", theme, false);
            ui.field(Ui::ROOT, "Name", "abc");
            let expected = crate::render::render(&mut ui, scale)?;
            let alpha = expected.data_as_u8_slice().as_chunks::<4>().0;
            assert!(
                alpha.iter().any(|p| p[3] == 0),
                "no transparent pixel at {scale}"
            );
            assert!(
                alpha.iter().any(|p| p[3] == 255),
                "no opaque pixel at {scale}"
            );
            let size = crate::render::layout(&mut ui, scale)?;
            let mut canvas = vec![0xa5; expected.data_as_u8_slice().len()];
            paint(&mut ui, scale, size, &mut canvas)?;
            let swapped: Vec<u8> = alpha
                .iter()
                .flat_map(|p| [p[2], p[1], p[0], p[3]])
                .collect();
            assert!(
                canvas == swapped,
                "the buffer differs from render's pixmap at {scale}"
            );
        }
        Ok(())
    }

    /// LP15, the driver's wiring: a window whose two buffers the compositor holds draws nothing,
    /// asks no frame and stays dirty; once the release of one is read, as the loop reads the
    /// compositor's events, the loop's next draw draws it into the buffer released.
    #[test]
    fn a_window_whose_buffers_are_both_held_draws_once_one_is_released() -> Result<(), Error> {
        let (client, server) = UnixStream::pair()?;
        let thread = compositor(server);
        let conn = Connection::from_socket(client)?;
        let (globals, mut queue) = registry_queue_init(&conn)?;
        let qh = queue.handle();
        let event_loop = EventLoop::try_new()?;
        let (actions, _receiver) = channel::channel();
        let mut app = new_app(
            Box::new(Idle),
            &conn,
            &globals,
            &qh,
            event_loop.handle(),
            false,
            actions,
        )?;
        let ui = Ui::new("Held", crate::Theme::default(), false);
        let app_id = "held".to_owned();
        let id = app.shell.open(ui, Role::Window { app_id }, None)?;
        // The first configure draws the window into the first buffer.
        queue.roundtrip(&mut app)?;
        // A change once the frame is shown, as at its frame callback: whether a frame is then
        // pending and whether the window is still dirty.
        let redraw = |app: &mut App| -> Result<(bool, bool), Error> {
            let surface = app.shell.get_mut(id).ok_or("the window closed")?;
            surface.frame_pending = false;
            surface.dirty = true;
            app.draw_dirty();
            let surface = app.shell.get_mut(id).ok_or("the window closed")?;
            Ok((surface.frame_pending, surface.dirty))
        };
        assert_eq!(
            redraw(&mut app)?,
            (true, false),
            "the second buffer was not drawn"
        );
        assert_eq!(
            redraw(&mut app)?,
            (false, true),
            "a third frame did not wait"
        );
        queue.roundtrip(&mut app)?;
        app.draw_dirty();
        let surface = app.shell.get_mut(id).ok_or("the window closed")?;
        let drawn = (surface.frame_pending, surface.dirty);
        assert_eq!(drawn, (true, false), "the release did not draw the window");
        let wl = surface.wl_surface().id().protocol_id();
        conn.roundtrip()?;
        drop((app, event_loop, globals, qh, queue, conn));
        let requests = thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        let attached: Vec<u32> = requests
            .iter()
            .filter(|(object, opcode, _)| *object == wl && *opcode == 1)
            .filter_map(|(_, _, args)| word(args, 0))
            .collect();
        let [first, second, third] = attached[..] else {
            return Err(format!("attached {attached:?}, not three buffers").into());
        };
        assert!(first != second && third == first, "attached {attached:?}");
        Ok(())
    }
}
