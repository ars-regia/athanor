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
    /// Whether a frame can be drawn now: not while the compositor holds both buffers. The
    /// `wl_buffer.release` of either wakes the driver's loop, which draws the surface then.
    pub(super) fn ready(&mut self) -> bool {
        self.held.as_mut().is_none_or(|(pool, _, buffers)| {
            buffers.len() < 2 || buffers.iter().any(|buffer| buffer.canvas(pool).is_some())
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
    use crate::driver::{new_app, Application, Event, Shell, SurfaceId};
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

    /// A compositor on `server` that offers wl_compositor and wl_shm (argb8888), answers each
    /// wl_display.sync, and releases a surface's buffer when a commit replaces it with another,
    /// as Sulphur does; it returns the requests it read once the client closed the connection.
    fn compositor(
        mut server: UnixStream,
    ) -> std::thread::JoinHandle<std::io::Result<Vec<Request>>> {
        std::thread::spawn(move || {
            let mut requests = Vec::new();
            let (mut registry, mut wl_compositor) = (0, 0);
            // Each surface's buffer attached since its last commit, and the one it shows.
            let mut buffers: HashMap<u32, (u32, u32)> = HashMap::new();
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
                        for (name, interface, version) in
                            [(1u32, "wl_compositor", 4u32), (2, "wl_shm", 1)]
                        {
                            let mut global = name.to_ne_bytes().to_vec();
                            global.extend(crate::driver::tests::string(interface));
                            global.extend_from_slice(&version.to_ne_bytes());
                            out.extend(message(new_id, 0, &global));
                        }
                        server.write_all(&out)?;
                    }
                    (1, 0) => {
                        let mut done = message(new_id, 0, &0u32.to_ne_bytes());
                        done.extend(message(1, 1, &new_id.to_ne_bytes()));
                        server.write_all(&done)?;
                    }
                    // wl_registry.bind: wl_compositor by name 1, wl_shm by name 2, which
                    // announces argb8888 (wl_shm.format 0).
                    (object, 0) if object == registry => match word(&args, 0) {
                        Some(1) => wl_compositor = last.unwrap_or(0),
                        Some(2) => {
                            let shm = last.unwrap_or(0);
                            server.write_all(&message(shm, 0, &0u32.to_ne_bytes()))?;
                        }
                        _ => {}
                    },
                    // wl_compositor.create_surface.
                    (object, 0) if wl_compositor != 0 && object == wl_compositor => {
                        buffers.insert(new_id, (0, 0));
                    }
                    // wl_surface.attach, then wl_surface.commit: the buffer replaced is released.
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
                                    server.write_all(&message(old, 0, &[]))?;
                                }
                            }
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
        if !frames.ready() {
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
        // third frame waits for a release.
        for _ in 0..3 {
            committed.push(draw(&mut frames, &wl_shm, &surface, big)?);
        }
        assert_eq!(committed, [true, true, false], "a third buffer was made");
        // The release of each frame replaced, read before the next draw, as the frame
        // callback that follows it would be.
        for size in [big, big, big, big, big, big, small, small, small, small] {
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
                pools.push(Pool { id: arg(0), bytes: arg(1), buffers: Vec::new(), destroyed: false, alone });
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
        assert_eq!(made, [vec![big, big], vec![small, small]], "the buffers made, by pool");
        for pool in &pools {
            let frame = pool.buffers.first().copied().map_or(0, slot);
            assert_eq!(pool.bytes, 2 * frame, "a pool of other than two frames: {:?}", pool.buffers);
            assert!(pool.destroyed, "a pool outlived its frames: {:?}", pool.buffers);
            assert!(pool.alone, "a pool made before the old one went: {:?}", pool.buffers);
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
            assert!(alpha.iter().any(|p| p[3] == 0), "no transparent pixel at {scale}");
            assert!(alpha.iter().any(|p| p[3] == 255), "no opaque pixel at {scale}");
            let size = crate::render::layout(&mut ui, scale)?;
            let mut canvas = vec![0xa5; expected.data_as_u8_slice().len()];
            paint(&mut ui, scale, size, &mut canvas)?;
            let swapped: Vec<u8> = alpha.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
            assert!(canvas == swapped, "the buffer differs from render's pixmap at {scale}");
        }
        Ok(())
    }
}
