//! The `wl_shm` buffers that the driver commits for the surfaces vello_cpu draws.

use smithay_client_toolkit::globals::ProvidesBoundGlobal;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use wayland_client::protocol::wl_shm;

use crate::render::Error;

/// The buffers the driver draws into: a new one at every draw, in one pool that only grows.
#[derive(Default)]
pub(super) struct Frames {
    pool: Option<SlotPool>,
    last: Option<Buffer>,
}

impl Frames {
    /// Whether a frame can be drawn now.
    pub(super) fn ready(&mut self) -> bool {
        true
    }

    /// A buffer of `width` by `height` pixels in ARGB8888 that the compositor does not hold, and
    /// its bytes.
    pub(super) fn free(
        &mut self,
        shm: &impl ProvidesBoundGlobal<wl_shm::WlShm, 1>,
        width: i32,
        height: i32,
    ) -> Result<(&Buffer, &mut [u8]), Error> {
        if self.pool.is_none() {
            self.pool = Some(SlotPool::new(4096, shm)?);
        }
        let Some(pool) = &mut self.pool else {
            return Err("no pool".into());
        };
        let (buffer, _) = pool.create_buffer(width, height, width * 4, wl_shm::Format::Argb8888)?;
        let buffer = self.last.insert(buffer);
        let canvas = buffer.canvas(pool).ok_or("a new buffer is held")?;
        Ok((buffer, canvas))
    }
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

        // Each pool: its id, its largest size, its buffers' sizes, and whether it was destroyed
        // before the next pool was made, or before the client went.
        let mut pools: Vec<(u32, u32, Vec<(i32, i32)>, bool)> = Vec::new();
        for (object, opcode, args) in &requests {
            let arg = |n: usize| word(args, n * 4).unwrap_or(0);
            if *object == shm && *opcode == 0 {
                pools.push((arg(0), arg(1), Vec::new(), false));
            } else if let Some(pool) = pools.iter_mut().find(|p| p.0 == *object) {
                match opcode {
                    0 => pool.2.push((arg(2) as i32, arg(3) as i32)),
                    1 => pool.3 = true,
                    2 => pool.1 = pool.1.max(arg(0)),
                    _ => {}
                }
            }
        }
        let made: Vec<_> = pools.iter().map(|p| p.2.clone()).collect();
        assert_eq!(
            made,
            [vec![big, big], vec![small, small]],
            "the buffers made, by pool"
        );
        for (_, bytes, buffers, destroyed) in &pools {
            let frame = buffers.first().copied().map_or(0, slot);
            assert_eq!(
                *bytes,
                2 * frame,
                "a pool of other than two frames: {buffers:?}"
            );
            assert!(destroyed, "a pool outlived its frames: {buffers:?}");
        }
        Ok(())
    }
}
