//! The headless backend (doc_own_stack.md OS6): virtual outputs of any number, size and scale,
//! drawn off screen and read back for comparison. A render node draws them through GBM, EGL and
//! GLES, and offers linux-dmabuf with its feedback and linux-drm-syncobj-v1 when the node can
//! wait on a syncobj; without one, Pixman draws them on the CPU, which needs no device at all.

use crate::a11y::Look;
use crate::background_effect::Blurs;
use crate::capture::{Pointer, Target};
use crate::input_method::PlacedPopup;
use crate::lock::Lock;
use crate::look::{FilterElement, Filters};
use crate::marks::Marks;
use crate::output_management::{set_can_sync, Step};
use crate::state::{draw_view, new_output, Backend, State, View};
use crate::Error;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::gbm::GbmDevice;
use smithay::backend::allocator::Fourcc;
use smithay::backend::drm::{DrmDeviceFd, DrmNode};
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::{RenderElement, RenderElementStates};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::multigpu::gbm::GbmGlesBackend;
use smithay::backend::renderer::multigpu::{ApiDevice, GpuManager};
use smithay::backend::renderer::pixman::PixmanRenderer;
use smithay::backend::renderer::{Bind, ExportMem, ImportDma, Offscreen, Texture};
use smithay::desktop::{Space, Window};
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::pixman::Image;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::Display;
use smithay::utils::{Buffer as BufferCoord, DeviceFd, Rectangle, Size, Transform};
use smithay::wayland::dmabuf::DmabufFeedbackBuilder;
use smithay::wayland::drm_syncobj::{supports_syncobj_eventfd, DrmSyncobjState};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::time::{Duration, Instant};

/// Every virtual output refreshes at 60 Hz, in mHz.
const REFRESH: i32 = 60_000;

/// How often the clients' frame times are logged.
const REPORT_EVERY: Duration = Duration::from_secs(10);

/// The pixel format of the off-screen buffers and of a frame read back: R, G, B, A bytes.
pub const FRAME_FORMAT: Fourcc = Fourcc::Abgr8888;

/// A virtual output: its size in pixels and its scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualOutput {
    pub width: i32,
    pub height: i32,
    pub scale: f64,
}

/// What draws the virtual outputs, and one off-screen buffer per output.
enum Gpu {
    Gbm {
        // The manager creates the EGL display and the GLES renderer for the node without the
        // unsafe calls doing it by hand would take.
        manager: GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>,
        node: DrmNode,
        buffers: Vec<GlesTexture>,
    },
    Pixman {
        renderer: PixmanRenderer,
        buffers: Vec<Image<'static, 'static>>,
    },
}

pub struct Headless {
    gpu: Gpu,
    outputs: Vec<Virtual>,
    /// The ticks so far, which number the frames the tap writes.
    #[cfg(feature = "frame-tap")]
    ticks: u64,
    /// The output whose steps of an output configuration the fixture has refused, as a monitor
    /// may refuse what its backend took to be possible.
    #[cfg(test)]
    pub refused: Option<Output>,
    /// Why the fixture fails to end a lease, as a GPU whose master the compositor is not
    /// (decision 36): until it is cleared, no lease ends.
    #[cfg(test)]
    pub lease_refused: Option<String>,
    /// The output the fixture keeps from being drawn, as a monitor plugged in and not yet
    /// presented.
    #[cfg(test)]
    pub undrawn: Option<Output>,
    /// The fixture stops the frame timer's draws and the flush that ends them, as the DRM
    /// backend draws only on request.
    #[cfg(test)]
    pub still: bool,
}

struct Virtual {
    output: Output,
    damage_tracker: OutputDamageTracker,
    /// The buffer holds this output's previous frame: only the damage is drawn again.
    drawn: bool,
}

/// A frame: what was drawn and, when asked for, its pixels in `FRAME_FORMAT`.
struct Drawn {
    states: RenderElementStates,
    damaged: bool,
    // Read back only by the fixture, through `State::capture`, and by the rig's frame tap.
    #[cfg_attr(not(test), allow(dead_code))]
    pixels: Option<Vec<u8>>,
}

/// Starts the headless backend: on the render node at `node`, or on Pixman without one.
pub fn start(
    event_loop: &mut EventLoop<'static, State>,
    display: Display<State>,
    node: Option<&Path>,
    outputs: &[VirtualOutput],
) -> Result<State, Error> {
    let dh = display.handle();
    let (gpu, device) = match node {
        Some(path) => {
            let (gpu, fd) = gbm(path)?;
            (gpu, Some((path, fd)))
        }
        None => (
            Gpu::Pixman {
                renderer: PixmanRenderer::new()?,
                buffers: Vec::new(),
            },
            None,
        ),
    };
    let headless = Headless {
        gpu,
        outputs: Vec::new(),
        #[cfg(feature = "frame-tap")]
        ticks: 0,
        #[cfg(test)]
        refused: None,
        #[cfg(test)]
        lease_refused: None,
        #[cfg(test)]
        undrawn: None,
        #[cfg(test)]
        still: false,
    };
    let mut state = State::new(event_loop, display, Backend::Headless(Box::new(headless)))?;
    for (index, spec) in outputs.iter().enumerate() {
        state.add_virtual_output(index, *spec)?;
    }

    match device {
        Some((path, fd)) => {
            let Backend::Headless(headless) = &mut state.backend else {
                return Err("the headless backend lost its render node".into());
            };
            let Gpu::Gbm { manager, node, .. } = &mut headless.gpu else {
                return Err("the headless backend lost its render node".into());
            };
            let renderer = gles(manager, node)?;
            let formats = renderer.dmabuf_formats();
            let pass = crate::look::prepare(renderer);
            crate::wl_drm::global(&dh, *node, &formats);
            let feedback = DmabufFeedbackBuilder::new(node.dev_id(), formats).build()?;
            if !pass {
                state.no_filter_pass();
            }
            state
                .dmabuf_state
                .create_global_with_default_feedback::<State>(&dh, &feedback);
            if supports_syncobj_eventfd(&fd) {
                state.syncobj_state = Some(DrmSyncobjState::new::<State>(&dh, fd));
                tracing::info!(node = %path.display(), "explicit sync: linux-drm-syncobj-v1 on the render node");
            } else {
                tracing::info!(node = %path.display(), "explicit sync: none, the render node cannot wait on a syncobj");
            }
        }
        // ponytail: no linux-dmabuf on Pixman, whose clients draw into wl_shm; offer it when a
        // client of the fixture needs to import through a mapping.
        None => tracing::info!("explicit sync: none, Pixman draws without a render node"),
    }

    report_frame_times(event_loop, &mut state)?;
    let period = Duration::from_secs_f64(1_000.0 / f64::from(REFRESH));
    event_loop
        .handle()
        .insert_source(Timer::from_duration(period), move |_, _, state| {
            state.tick(period);
            TimeoutAction::ToDuration(period)
        })
        .map_err(|e| e.error)?;
    Ok(state)
}

/// Keeps the frame times of `state` and logs them every `REPORT_EVERY`, on either backend.
pub fn report_frame_times(
    event_loop: &EventLoop<'static, State>,
    state: &mut State,
) -> Result<(), Error> {
    state.frame_stats = Some(FrameStats::default());
    event_loop
        .handle()
        .insert_source(Timer::from_duration(REPORT_EVERY), |_, _, state| {
            if let Some(stats) = &mut state.frame_stats {
                stats.report();
            }
            TimeoutAction::ToDuration(REPORT_EVERY)
        })
        .map_err(|e| e.error)?;
    Ok(())
}

/// Opens the render node at `path` and its GBM device under the GPU manager.
fn gbm(path: &Path) -> Result<(Gpu, DrmDeviceFd), Error> {
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    let fd = DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file)));
    let node = DrmNode::from_file(&fd)?;
    let mut api = GbmGlesBackend::default();
    api.add_node(node, GbmDevice::new(fd.clone())?)?;
    let mut manager = GpuManager::new(api)?;
    gles(&mut manager, &node)?;
    tracing::info!(node = %path.display(), "drawing on the render node through GBM and GLES");
    Ok((
        Gpu::Gbm {
            manager,
            node,
            buffers: Vec::new(),
        },
        fd,
    ))
}

/// The GLES renderer of `node`.
pub fn gles<'a>(
    manager: &'a mut GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>,
    node: &DrmNode,
) -> Result<&'a mut GlesRenderer, Error> {
    manager
        .devices_mut()?
        .find(|device| device.node() == node)
        .map(ApiDevice::renderer_mut)
        .ok_or_else(|| format!("no renderer for {node}").into())
}

impl State {
    /// Adds virtual output `index`, to the right of the others, with its off-screen buffer.
    fn add_virtual_output(&mut self, index: usize, spec: VirtualOutput) -> Result<(), Error> {
        let Backend::Headless(headless) = &mut self.backend else {
            return Err("virtual outputs need the headless backend".into());
        };
        let size = Size::<i32, BufferCoord>::from((spec.width, spec.height));
        match &mut headless.gpu {
            Gpu::Gbm {
                manager,
                node,
                buffers,
            } => buffers.push(gles(manager, node)?.create_buffer(FRAME_FORMAT, size)?),
            Gpu::Pixman { renderer, buffers } => {
                buffers.push(renderer.create_buffer(FRAME_FORMAT, size)?)
            }
        }
        let output = new_output(
            &self.display_handle,
            &format!("headless-{index}"),
            "Headless",
            (spec.width, spec.height).into(),
            REFRESH,
            Transform::Normal,
            spec.scale,
        );
        // A virtual output follows whatever refresh it is given.
        set_can_sync(&output, true);
        headless.outputs.push(Virtual {
            damage_tracker: OutputDamageTracker::from_output(&output),
            output: output.clone(),
            drawn: false,
        });
        self.map_output(&output);
        Ok(())
    }

    /// Takes a step of an output configuration: a virtual output disabled is no longer drawn
    /// (`tick`), one enabled or given another mode gets a buffer of its mode's size, and
    /// adaptive sync changes nothing it draws.
    pub(crate) fn headless_step(&mut self, step: &Step) -> Result<(), String> {
        let Backend::Headless(headless) = &mut self.backend else {
            return Err("not the headless backend".into());
        };
        #[cfg(test)]
        if headless.refused.as_ref() == Some(step.output()) {
            return Err("the fixture refused the step".into());
        }
        let (Step::Mode { output, to, .. }
        | Step::Enable {
            output, mode: to, ..
        }) = step
        else {
            return Ok(());
        };
        let index = headless
            .outputs
            .iter()
            .position(|virt| virt.output == *output)
            .ok_or("not a virtual output")?;
        let size = Size::<i32, BufferCoord>::from((to.size.w, to.size.h));
        match &mut headless.gpu {
            Gpu::Gbm {
                manager,
                node,
                buffers,
            } => {
                let renderer = gles(manager, node).map_err(|error| error.to_string())?;
                let buffer = renderer
                    .create_buffer(FRAME_FORMAT, size)
                    .map_err(|error| error.to_string())?;
                *buffers.get_mut(index).ok_or("no buffer")? = buffer;
            }
            Gpu::Pixman { renderer, buffers } => {
                let buffer = renderer
                    .create_buffer(FRAME_FORMAT, size)
                    .map_err(|error| error.to_string())?;
                *buffers.get_mut(index).ok_or("no buffer")? = buffer;
            }
        }
        let virt = &mut headless.outputs[index];
        virt.drawn = false;
        virt.damage_tracker = OutputDamageTracker::from_output(&virt.output);
        Ok(())
    }

    /// Draws every output, then sends presentation feedback and frame callbacks.
    pub(crate) fn tick(&mut self, period: Duration) {
        let marks = self.marks();
        let Backend::Headless(headless) = &mut self.backend else {
            return;
        };
        #[cfg(test)]
        if headless.still {
            return;
        }
        let frame_target = self.clock.now() + period;
        #[cfg(feature = "frame-tap")]
        {
            headless.ticks = headless.ticks.wrapping_add(1);
        }
        let mut frames = Vec::with_capacity(headless.outputs.len());
        let mut shown = 0;
        for index in 0..headless.outputs.len() {
            let started = Instant::now();
            let output = headless.outputs[index].output.clone();
            if self.output_management.is_disabled(&output) {
                continue;
            }
            shown += 1;
            #[cfg(test)]
            if headless.undrawn.as_ref() == Some(&output) {
                continue;
            }
            let popups = self.composing.popups_on(&self.space, &output);
            let pointer = self.seat.get_pointer().map(|p| p.current_location());
            let look = self
                .a11y
                .look(&output, self.space.output_geometry(&output), pointer);
            let view = (&self.space, self.lock.as_ref(), &popups[..], &marks, look);
            match headless.draw(index, view, cfg!(feature = "frame-tap")) {
                Ok(drawn) => {
                    // The frame has been waited for: this is its time to its sync point.
                    let time = started.elapsed();
                    #[cfg(feature = "frame-tap")]
                    tap(index, headless.ticks, &drawn);
                    frames.push((headless.outputs[index].output.clone(), drawn, time));
                    if let Some(stats) = &mut self.frame_stats {
                        stats.drew(time);
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, output = index, "an output could not be drawn");
                    // The check would pass on the frames it did not see.
                    #[cfg(feature = "frame-tap")]
                    std::process::exit(1);
                }
            }
        }
        let all_drawn = frames.len() == shown;
        for (output, drawn, time) in frames {
            self.frame_done(&output, &drawn.states, drawn.damaged, frame_target, period);
            if drawn.damaged {
                self.material_frame(&output, time);
            }
        }
        self.serve_captures();
        // A lock is confirmed only once every output shows it.
        if all_drawn {
            self.locked_drawn();
        }
        self.space.refresh();
        self.send_toplevel_states();
        self.send_dock_overlaps();
        self.refresh_materials();
        self.popups.cleanup();
        if let Err(error) = self.display_handle.flush_clients() {
            tracing::warn!(%error, "the clients could not be flushed");
        }
    }
}

/// Writes a frame that changed to `<ATHANOR_FRAME_TAP>/<output>-<tick>.rgba`. A frame that cannot be
/// written ends the compositor: the check would pass on the frames it did not see. It takes its name
/// once whole, for the scene may end the compositor while it writes.
#[cfg(feature = "frame-tap")]
fn tap(index: usize, tick: u64, drawn: &Drawn) {
    if !drawn.damaged {
        return;
    }
    let write = || {
        let pixels = drawn.pixels.as_ref();
        let pixels = pixels.ok_or_else(|| std::io::Error::other("the frame was not read back"))?;
        let dir = std::env::var_os("ATHANOR_FRAME_TAP")
            .ok_or_else(|| std::io::Error::other("ATHANOR_FRAME_TAP is not set"))?;
        let partial = Path::new(&dir).join("partial");
        // nosemgrep: state-write-outside-atomic (a frame of a test run, not state)
        std::fs::write(&partial, pixels)?;
        // nosemgrep: state-write-outside-atomic (the same frame; a sync of each would slow the run)
        std::fs::rename(
            &partial,
            Path::new(&dir).join(format!("{index}-{tick:08}.rgba")),
        )
    };
    if let Err(error) = write() {
        tracing::error!(%error, "a frame could not be written");
        std::process::exit(1);
    }
}

impl Headless {
    /// The render node that draws, none under Pixman.
    pub fn render_node(&self) -> Option<DrmNode> {
        match &self.gpu {
            Gpu::Gbm { node, .. } => Some(*node),
            Gpu::Pixman { .. } => None,
        }
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> Result<(), Error> {
        match &mut self.gpu {
            Gpu::Gbm { manager, node, .. } => {
                gles(manager, node)?.import_dmabuf(dmabuf, None)?;
            }
            Gpu::Pixman { renderer, .. } => {
                renderer.import_dmabuf(dmabuf, None)?;
            }
        }
        Ok(())
    }

    /// Draws what a capture source names off screen and gives `take` its pixels
    /// (`capture::read_back`).
    pub fn read_back<O>(
        &mut self,
        what: &Target,
        space: &Space<Window>,
        marks: &Marks,
        pointer: Option<Pointer<'_>>,
        take: impl FnOnce(&[u8]) -> Result<O, Error>,
    ) -> Result<O, Error> {
        match &mut self.gpu {
            Gpu::Gbm { manager, node, .. } => crate::capture::read_back::<_, GlesTexture, _>(
                gles(manager, node)?,
                what,
                space,
                marks,
                pointer,
                take,
            ),
            Gpu::Pixman { renderer, .. } => crate::capture::read_back::<_, Image, _>(
                renderer, what, space, marks, pointer, take,
            ),
        }
    }

    /// Draws output `index` as `view` holds it: the space, the lock, the input method's popups
    /// and the magnifier and filters; and reads its pixels back when `read`.
    fn draw(&mut self, index: usize, view: Shown<'_>, read: bool) -> Result<Drawn, Error> {
        let virt = self
            .outputs
            .get_mut(index)
            .ok_or_else(|| format!("no output {index}"))?;
        let missing = || format!("no buffer for output {index}");
        let drawn = match &mut self.gpu {
            Gpu::Gbm {
                manager,
                node,
                buffers,
            } => {
                let buffer = buffers.get_mut(index).ok_or_else(missing)?;
                draw(gles(manager, node)?, buffer, virt, view, read)
            }
            Gpu::Pixman { renderer, buffers } => {
                let buffer = buffers.get_mut(index).ok_or_else(missing)?;
                draw(renderer, buffer, virt, view, read)
            }
        };
        // The tracker counts a failed frame as drawn: a new one draws the next frame whole, so
        // a lock is confirmed only once it is in the buffer.
        let drawn = drawn.inspect_err(|_| {
            virt.damage_tracker = OutputDamageTracker::from_output(&virt.output);
        })?;
        virt.drawn = true;
        Ok(drawn)
    }
}

/// What an output is drawn from: the space, the lock, the input method's popups, the windows'
/// marks, and what the magnifier and the filters do to it.
type Shown<'a> = (
    &'a Space<Window>,
    Option<&'a Lock>,
    &'a [PlacedPopup],
    &'a Marks,
    Look,
);

/// Draws the space on `virt` into `buffer`, or only its lock surface while the lock holds the
/// session, and reads the frame back when `read`.
fn draw<R, T>(
    renderer: &mut R,
    buffer: &mut T,
    virt: &mut Virtual,
    (space, lock, popups, marks, look): Shown<'_>,
    read: bool,
) -> Result<Drawn, Error>
where
    R: Filters + Blurs + ExportMem + Bind<T>,
    R::TextureId: Send + Clone + Texture + 'static,
    R::Error: 'static,
    FilterElement<R::TextureId>: RenderElement<R>,
{
    let age = usize::from(virt.drawn);
    let mut target = renderer.bind(buffer)?;
    let view = View::of(space, lock, popups, marks, &virt.output);
    let result = draw_view(
        renderer,
        &mut target,
        &virt.output,
        age,
        view,
        Vec::new(),
        &mut virt.damage_tracker,
        look,
    )
    .map_err(|error| format!("{error:?}"))?;
    // Smithay releases a client's buffer when the renderer drops its texture, not when the GPU
    // has finished sampling it: the frame is waited for here, before its frame callbacks invite
    // the clients to reuse their buffers. Pixman's sync point has already signalled; on GLES
    // this blocks the loop for one frame of GPU work, which only the headless backend can
    // afford. The DRM backend (task 8) must not drop the sync point either: Smithay's
    // DrmCompositor passes it to the KMS commit as the plane's IN_FENCE_FD when the fence can
    // be exported, and waits as here when it cannot (as anvil does for its swapchain frame).
    result.sync.wait()?;
    let damaged = result.damage.is_some();
    let states = result.states;
    let pixels = if read {
        let size = virt
            .output
            .current_mode()
            .ok_or("the output has no mode")?
            .size;
        let region = Rectangle::from_size(Size::<i32, BufferCoord>::from((size.w, size.h)));
        let mapping = renderer.copy_framebuffer(&target, region, FRAME_FORMAT)?;
        Some(renderer.map_texture(&mapping)?.to_vec())
    } else {
        None
    };
    Ok(Drawn {
        states,
        damaged,
        pixels,
    })
}

/// Each client surface's commits of a new buffer: how often, through dmabuf, with an acquire
/// point of linux-drm-syncobj-v1; and how long the outputs take to draw. Logged every
/// `REPORT_EVERY` and reset.
#[derive(Default)]
pub struct FrameStats {
    surfaces: HashMap<ObjectId, Commits>,
    draws: Timing,
}

#[derive(Default)]
struct Commits {
    pid: Option<i32>,
    last: Option<Instant>,
    dmabuf: u64,
    syncobj: u64,
    gaps: Timing,
    /// The gaps over two frames of the surface's output (`over_two_frames`), logged as
    /// `over_two_frames`.
    late: u64,
}

/// A count, a sum and a maximum of durations.
#[derive(Default)]
struct Timing {
    count: u64,
    total: Duration,
    max: Duration,
}

/// Whether `gap`, between two new buffers of a surface, is over two frames of its output: past
/// two periods and a half of `period`, its output's refresh period, so that a gap of exactly two
/// VBlanks is not over at any refresh (at 59.934 Hz it is 33.37 ms, over a fixed 60 Hz bound),
/// and the jitter of a commit's time stays under half a period. A gap counts whether the client
/// drew late or had nothing new to draw. With no period, on a surface whose primary output
/// Smithay has cleared, no gap counts. Smithay clears it only when a frame of that output is
/// composed without the surface, so a surface that left the space can keep its last output.
fn over_two_frames(gap: Duration, period: Option<Duration>) -> bool {
    period
        .and_then(|period| period.checked_mul(5))
        .and_then(|five| five.checked_div(2))
        .is_some_and(|limit| gap > limit)
}

impl Timing {
    fn add(&mut self, value: Duration) {
        self.count += 1;
        self.total += value;
        self.max = self.max.max(value);
    }

    fn mean_ms(&self) -> f64 {
        match self.count {
            0 => 0.0,
            n => self.total.as_secs_f64() * 1_000.0 / n as f64,
        }
    }
}

impl FrameStats {
    /// A commit of a new buffer on `surface`, shown on an output of refresh period `period`, or
    /// on none.
    pub fn commit(
        &mut self,
        surface: ObjectId,
        pid: Option<i32>,
        dmabuf: bool,
        syncobj: bool,
        period: Option<Duration>,
    ) {
        let now = Instant::now();
        let commits = self.surfaces.entry(surface).or_default();
        commits.pid = pid;
        if let Some(last) = commits.last.replace(now) {
            let gap = now - last;
            commits.gaps.add(gap);
            if over_two_frames(gap, period) {
                commits.late = commits.late.saturating_add(1);
            }
        }
        commits.dmabuf += u64::from(dmabuf);
        commits.syncobj += u64::from(syncobj);
    }

    pub fn drew(&mut self, took: Duration) {
        self.draws.add(took);
    }

    fn report(&mut self) {
        tracing::info!(
            draws = self.draws.count,
            mean_ms = format!("{:.2}", self.draws.mean_ms()),
            max_ms = format!("{:.2}", self.draws.max.as_secs_f64() * 1_000.0),
            "frame times: outputs drawn"
        );
        // A surface with no new buffer for a whole period, gone or idle, is forgotten.
        self.surfaces.retain(|_, commits| commits.gaps.count > 0);
        for (surface, commits) in &mut self.surfaces {
            tracing::info!(
                %surface,
                pid = ?commits.pid,
                frames = commits.gaps.count,
                dmabuf = commits.dmabuf,
                syncobj = commits.syncobj,
                mean_ms = format!("{:.2}", commits.gaps.mean_ms()),
                max_ms = format!("{:.2}", commits.gaps.max.as_secs_f64() * 1_000.0),
                over_two_frames = commits.late,
                "frame times: a client's commits"
            );
            *commits = Commits {
                pid: commits.pid,
                last: commits.last,
                ..Commits::default()
            };
        }
        self.draws = Timing::default();
    }
}

// Test-only code comes last: `verify.py panics` stops reading a file where it begins.
#[cfg(test)]
impl State {
    /// The pixels of output `index` as the space now stands, `FRAME_FORMAT`, row by row from
    /// the top.
    pub fn capture(&mut self, index: usize) -> Result<Vec<u8>, Error> {
        let marks = self.marks();
        let Backend::Headless(headless) = &mut self.backend else {
            return Err("only the headless backend reads frames back".into());
        };
        let (popups, look) = match headless.outputs.get(index) {
            Some(virt) => {
                let pointer = self.seat.get_pointer().map(|p| p.current_location());
                let area = self.space.output_geometry(&virt.output);
                (
                    self.composing.popups_on(&self.space, &virt.output),
                    self.a11y.look(&virt.output, area, pointer),
                )
            }
            None => (Vec::new(), Look::default()),
        };
        let view = (&self.space, self.lock.as_ref(), &popups[..], &marks, look);
        headless
            .draw(index, view, true)?
            .pixels
            .ok_or_else(|| "the frame was not read back".into())
    }
}

#[cfg(test)]
mod tests {
    use super::{over_two_frames, FrameStats};
    use smithay::reexports::wayland_server::backend::ObjectId;
    use std::time::Duration;

    #[test]
    fn a_report_resets_the_period_and_forgets_idle_surfaces() {
        let mut stats = FrameStats::default();
        stats.drew(Duration::from_millis(5));
        stats.drew(Duration::from_millis(40));
        assert_eq!(stats.draws.count, 2);
        assert_eq!(stats.draws.max, Duration::from_millis(40));
        // One commit is no interval yet; the second is one.
        stats.commit(ObjectId::null(), Some(7), true, false, None);
        assert_eq!(stats.surfaces[&ObjectId::null()].gaps.count, 0);
        stats.commit(ObjectId::null(), Some(7), true, true, None);
        assert_eq!(stats.surfaces[&ObjectId::null()].gaps.count, 1);

        stats.report();
        assert_eq!(stats.draws.count, 0);
        let kept = &stats.surfaces[&ObjectId::null()];
        assert_eq!((kept.gaps.count, kept.dmabuf, kept.syncobj), (0, 0, 0));
        assert_eq!(kept.pid, Some(7));
        assert!(kept.last.is_some());
        // A surface with no new buffer for a whole period is forgotten.
        stats.report();
        assert!(stats.surfaces.is_empty());
    }

    /// A gap between new buffers is over two frames past two periods and a half of the
    /// surface's output, whatever its refresh; a surface no output shows has no period to count
    /// against.
    #[test]
    fn a_gap_is_over_two_frames_only_past_two_refreshes() {
        // The period as `udev.rs` computes it from the mode's refresh in mHz.
        let period = |refresh: i32| Some(Duration::from_secs_f64(1_000.0 / f64::from(refresh)));
        let slow = period(59_934).expect("a period");
        assert!(
            !over_two_frames(slow * 2, Some(slow)),
            "two VBlanks at 59.934 Hz"
        );
        assert!(
            over_two_frames(slow * 3, Some(slow)),
            "three VBlanks at 59.934 Hz"
        );
        assert!(
            !over_two_frames(Duration::from_micros(33_400), period(60_000)),
            "two VBlanks at 60 Hz"
        );
        assert!(
            over_two_frames(Duration::from_millis(21), period(144_000)),
            "three VBlanks at 144 Hz"
        );
        assert!(
            !over_two_frames(Duration::from_secs(1), None),
            "on no output"
        );
    }
}
