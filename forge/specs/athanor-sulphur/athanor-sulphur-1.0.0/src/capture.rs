//! ext-image-copy-capture-v1 of a window, named through ext-foreign-toplevel-list-v1 and the
//! toplevel capture source (doc_own_stack.md, C1 task 4), or of an output, named by its
//! wl_output through the output capture source (OS9 task 2), or of a workspace, named through
//! athanor-workspace-v1 (decision 32). A window is drawn off screen at scale 1, an output as it
//! draws itself, with the pointer when the session asks for cursors (`paint_cursors`), a
//! workspace as its output draws its windows, with their marks and nothing else, and each is
//! copied into the client's wl_shm buffer at the next frame of the outputs. Nothing is captured
//! while the session is locked (spike Q7).

use crate::a11y::Look;
use crate::background_effect::Blurs;
use crate::cursor::{pointer_on, Cursor};
use crate::look::{FilterElement, Filters};
use crate::marks::{Marks, Stacked};
use crate::space::Space;
use crate::state::{draw_view, Backend, State, View};
use crate::workspace::WorkspaceId;
use crate::Error;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::{AsRenderElements, RenderElement};
use smithay::backend::renderer::gles::GlesTexture;
use smithay::backend::renderer::{Bind, ExportMem, Offscreen, Texture};
use smithay::desktop::Window;
use smithay::input::pointer::CursorImageStatus;
use smithay::output::{Output, WeakOutput};
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm};
use smithay::utils::{Buffer, Logical, Point, Rectangle, Size, Transform};
use smithay::wayland::foreign_toplevel_list::{
    ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
};
use smithay::wayland::image_capture_source::{
    ImageCaptureSource, ImageCaptureSourceHandler, OutputCaptureSourceHandler,
    OutputCaptureSourceState, ToplevelCaptureSourceHandler, ToplevelCaptureSourceState,
};
use smithay::wayland::image_copy_capture::{
    BufferConstraints, CaptureFailureReason, Frame, FrameRef, ImageCopyCaptureHandler,
    ImageCopyCaptureState, Session, SessionRef,
};
use smithay::wayland::shm::with_buffer_contents_mut;
use std::time::Duration;

/// The format a window or an output is read back in: R, G, B, A bytes, swapped into the
/// client's B, G, R, A.
const READ_FORMAT: smithay::backend::allocator::Fourcc = crate::headless::FRAME_FORMAT;

/// The longest side of a window or an output that can be captured: a window's geometry follows
/// its subsurfaces, which a client places where it likes, and the compositor reads it into
/// memory.
const MAX_SIDE: i32 = 8192;

/// What a capture source names.
enum Captured {
    /// A window: the identifier of its foreign toplevel handle.
    Window(String),
    /// An output, which the source does not keep alive.
    Output(WeakOutput),
    /// A workspace, active or not.
    Workspace(WorkspaceId),
}

/// The capture source of the workspace `id`; of none, a source whose every session is refused.
pub(crate) fn workspace_source(id: Option<WorkspaceId>) -> ImageCaptureSource {
    let source = ImageCaptureSource::new();
    if let Some(id) = id {
        source
            .user_data()
            .insert_if_missing_threadsafe(|| Captured::Workspace(id));
    }
    source
}

/// The pointer a capture of an output draws: the cursor theme, the cursor the pointer shows and
/// where the pointer is, in the space's coordinates.
pub struct Pointer<'a> {
    pub cursor: &'a mut Cursor,
    pub status: CursorImageStatus,
    pub location: Point<f64, Logical>,
}

/// What a capture source names, as it stands now.
pub enum Target {
    Window(Window),
    Output(Output),
    /// A workspace of `output`: its windows, front to back, each with its geometry in the
    /// space, where it is shown or where it comes back.
    Workspace {
        output: Output,
        windows: Vec<(Window, Rectangle<i32, Logical>)>,
    },
}

impl Target {
    /// The size of its frames in pixels: a window's at scale 1, an output's mode. None when it
    /// cannot be captured.
    fn size(&self) -> Option<(i32, i32)> {
        let (width, height) = match self {
            Target::Window(window) => {
                let size = window.geometry().size;
                (size.w, size.h)
            }
            Target::Output(output) | Target::Workspace { output, .. } => {
                let size = output.current_mode()?.size;
                (size.w, size.h)
            }
        };
        let fits = (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height);
        fits.then_some((width, height))
    }

    /// The transform of its frames: an output is read back as it is scanned out.
    fn transform(&self) -> Transform {
        match self {
            Target::Window(_) => Transform::Normal,
            Target::Output(output) | Target::Workspace { output, .. } => output.current_transform(),
        }
    }
}

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevel_state
    }
}

impl ImageCaptureSourceHandler for State {}

impl ToplevelCaptureSourceHandler for State {
    fn toplevel_capture_source_state(&mut self) -> &mut ToplevelCaptureSourceState {
        &mut self.toplevel_capture_state
    }

    fn toplevel_source_created(
        &mut self,
        source: ImageCaptureSource,
        toplevel: ForeignToplevelHandle,
    ) {
        source
            .user_data()
            .insert_if_missing_threadsafe(|| Captured::Window(toplevel.identifier()));
    }
}

impl OutputCaptureSourceHandler for State {
    fn output_capture_source_state(&mut self) -> &mut OutputCaptureSourceState {
        &mut self.output_capture_state
    }

    fn output_source_created(&mut self, source: ImageCaptureSource, output: &Output) {
        source
            .user_data()
            .insert_if_missing_threadsafe(|| Captured::Output(output.downgrade()));
    }
}

impl ImageCopyCaptureHandler for State {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.image_copy_capture_state
    }

    /// The size of the window or the output, in wl_shm only; none while locked, which refuses
    /// the session.
    // ponytail: no dmabuf capture; offer it when a client streams a window (the portal, task 7).
    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        if self.lock.is_some() {
            return None;
        }
        let (_, (width, height)) = self.captured(source)?;
        Some(constraints(width, height))
    }

    fn new_session(&mut self, session: Session) {
        self.capture_sessions.push(session);
    }

    /// Queued for the next frame of the outputs, which paces a client capturing continuously.
    /// On DRM an output draws only when something asks it to, so the frame asks: a powered
    /// output where nothing changes would otherwise never draw, and never answer it. An output
    /// the power client has turned off still does not draw, so its frame waits until it is on.
    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        if self.lock.is_some() {
            frame.fail(CaptureFailureReason::Stopped);
            return;
        }
        self.captures.push((session.clone(), frame));
        self.request_redraw();
    }

    fn frame_aborted(&mut self, frame: FrameRef) {
        self.captures.retain(|(_, queued)| *queued != frame);
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        self.capture_sessions.retain(|kept| *kept != session);
        self.captures.retain(|(queued, _)| *queued != session);
    }
}

/// Buffers of `width` by `height` pixels in wl_shm, with or without alpha.
fn constraints(width: i32, height: i32) -> BufferConstraints {
    BufferConstraints {
        size: Size::from((width, height)),
        shm: vec![wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888],
        dma: None,
    }
}

impl State {
    /// The window or the output `source` names, if it is still mapped, minimised or on an
    /// inactive workspace, and of a size that can be captured, with that size.
    fn captured(&self, source: &ImageCaptureSource) -> Option<(Target, (i32, i32))> {
        let target = match source.user_data().get::<Captured>()? {
            // A window out of the space keeps its thumbnail, drawn from its last buffer.
            Captured::Window(id) => self
                .space
                .elements()
                .chain(self.minimised.iter().map(|(window, _)| window))
                .chain(self.parked.iter().map(|(window, _)| window))
                .find(|window| {
                    window
                        .user_data()
                        .get::<ForeignToplevelHandle>()
                        .is_some_and(|handle| &handle.identifier() == id)
                })
                .cloned()
                .map(Target::Window)?,
            Captured::Output(output) => output
                .upgrade()
                .filter(|output| self.space.outputs().any(|mapped| mapped == output))
                .map(Target::Output)?,
            Captured::Workspace(id) => self.workspace_target(*id)?,
        };
        let size = target.size()?;
        Some((target, size))
    }

    /// The workspace `id` as its output draws it, if it is still on one: the windows of the
    /// active workspace from the space, those of an inactive one where they come back. A
    /// minimised window, which the output does not show, is not among them.
    fn workspace_target(&self, id: WorkspaceId) -> Option<Target> {
        let output = self.output_of_workspace(id)?;
        let on = |window: &Window| self.workspace_of(window) == Some(id);
        let windows = if self.active_workspace(&output) == Some(id) {
            self.space
                .elements()
                .rev()
                .filter(|window| on(window))
                .filter_map(|window| Some((window.clone(), self.space.element_geometry(window)?)))
                .collect()
        } else {
            self.parked
                .iter()
                .rev()
                .filter(|(window, _)| on(window))
                .map(|(window, at)| {
                    let at = self.reachable(window, *at);
                    (window.clone(), Rectangle::new(at, window.geometry().size))
                })
                .collect()
        };
        Some(Target::Workspace { output, windows })
    }

    /// Answers the queued frames: each window or output is drawn and copied into its client's
    /// buffer. A buffer of the wrong size fails, and its session learns the new size.
    // ponytail: the whole window each time, with full damage; damage since the session's last
    // frame when a client streams one.
    pub fn serve_captures(&mut self) {
        self.image_copy_capture_state.cleanup();
        for (session, frame) in std::mem::take(&mut self.captures) {
            if self.lock.is_some() {
                frame.fail(CaptureFailureReason::Stopped);
                continue;
            }
            let Some((target, (width, height))) = self.captured(&session.source()) else {
                // Dropping the session sends the `stopped` that `failed(stopped)` points to.
                frame.fail(CaptureFailureReason::Stopped);
                self.capture_sessions.retain(|kept| *kept != session);
                continue;
            };
            let mut marks = self.marks();
            // The pointer, and the drag icons with it, only when the session asks for cursors,
            // `paint_cursors`; never in a workspace's frame (decision 32).
            let cursor = session.draw_cursor() && !matches!(target, Target::Workspace { .. });
            if !cursor {
                marks.drag.clear();
            }
            let status = self.shown_cursor();
            let pointer = self
                .seat
                .get_pointer()
                .filter(|_| cursor)
                .map(|pointer| Pointer {
                    cursor: &mut self.cursor,
                    status,
                    location: pointer.current_location(),
                });
            let copy = |pixels: &[u8]| copy_into(&frame.buffer(), width, height, pixels);
            let copied = match &mut self.backend {
                Backend::Headless(headless) => {
                    headless.read_back(&target, &self.space, &marks, pointer, copy)
                }
                Backend::Drm(drm) => drm.read_back(&target, &self.space, &marks, pointer, copy),
                Backend::Nested(nested) => read_back::<_, GlesTexture, _>(
                    nested.backend.renderer(),
                    &target,
                    &self.space,
                    &marks,
                    pointer,
                    copy,
                ),
            };
            match copied {
                Ok(true) => {
                    frame.success(target.transform(), None, Duration::from(self.clock.now()))
                }
                Ok(false) => {
                    session.update_constraints(constraints(width, height));
                    frame.fail(CaptureFailureReason::BufferConstraints);
                }
                Err(error) => {
                    tracing::warn!(%error, "a window, an output or a workspace could not be captured");
                    frame.fail(CaptureFailureReason::Unknown);
                }
            }
        }
    }
}

/// Draws `what` off screen and gives `take` its pixels, `READ_FORMAT`, row by row from the top: a
/// window at scale 1, an output as it draws `space`, whole, with `pointer` when it is on that
/// output, and without the magnifier and the colour filters, which are the user's view and not
/// the screen's contents (AX10); a workspace as its output draws its windows and their marks,
/// over transparency.
pub fn read_back<R, T, O>(
    renderer: &mut R,
    what: &Target,
    space: &Space,
    marks: &Marks,
    pointer: Option<Pointer<'_>>,
    take: impl FnOnce(&[u8]) -> Result<O, Error>,
) -> Result<O, Error>
where
    R: Filters + Blurs + ExportMem + Offscreen<T> + Bind<T>,
    R::TextureId: Send + Clone + Texture + 'static,
    R::Error: 'static,
    FilterElement<R::TextureId>: RenderElement<R>,
{
    let (width, height) = what.size().ok_or("nothing of a size to capture")?;
    let size = Size::<i32, Buffer>::from((width, height));
    let mut buffer = renderer.create_buffer(READ_FORMAT, size)?;
    let mut target = renderer.bind(&mut buffer)?;
    match what {
        // ponytail: a window is captured without the pointer, whatever `paint_cursors` says; draw
        // it over the window when a client streams one with the cursor (the portal, task 7).
        Target::Window(window) => {
            // The window's geometry, without its shadow, starts at the buffer's origin.
            let location = (Point::default() - window.geometry().loc).to_physical(1);
            let elements: Vec<WaylandSurfaceRenderElement<R>> =
                window.render_elements(renderer, location, 1.0.into(), 1.0);
            let mut tracker = OutputDamageTracker::new((width, height), 1.0, Transform::Normal);
            let result = tracker
                .render_output(renderer, &mut target, 0, &elements, [0.0; 4])
                .map_err(|error| format!("{error:?}"))?;
            result.sync.wait()?;
        }
        Target::Output(output) => {
            let pointer: Vec<Stacked<R>> = pointer
                .map(|p| pointer_on(renderer, p.cursor, &p.status, p.location, space, output))
                .unwrap_or_default();
            let mut tracker = OutputDamageTracker::from_output(output);
            // ponytail: without the input method's popups; pass them in when a capture needs them.
            let view = View::Space(space, &[], marks);
            let look = Look::default();
            let result = draw_view(
                renderer,
                &mut target,
                output,
                0,
                view,
                pointer,
                &mut tracker,
                look,
            )
            .map_err(|error| format!("{error:?}"))?;
            result.sync.wait()?;
        }
        Target::Workspace { output, windows } => {
            let elements = crate::marks::workspace(renderer, windows, space, output, marks);
            let mut tracker = OutputDamageTracker::from_output(output);
            let result = tracker
                .render_output(renderer, &mut target, 0, &elements, [0.0; 4])
                .map_err(|error| format!("{error:?}"))?;
            result.sync.wait()?;
        }
    }
    let mapping = renderer.copy_framebuffer(&target, Rectangle::from_size(size), READ_FORMAT)?;
    take(renderer.map_texture(&mapping)?)
}

/// Copies `pixels`, `width` by `height` in `READ_FORMAT`, into the client's wl_shm `buffer`,
/// swapping R and B. False when the buffer is not of that size or format.
#[allow(unsafe_code)]
fn copy_into(buffer: &WlBuffer, width: i32, height: i32, pixels: &[u8]) -> Result<bool, Error> {
    let row = usize::try_from(width)? * 4;
    let rows = usize::try_from(height)?;
    if pixels.len() != row * rows {
        return Err("the window or the output was read back at another size".into());
    }
    let copied = with_buffer_contents_mut(buffer, |ptr, len, data| {
        let fits = data.width == width
            && data.height == height
            && matches!(
                data.format,
                wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888
            );
        let (Ok(offset), Ok(stride)) = (usize::try_from(data.offset), usize::try_from(data.stride))
        else {
            return false;
        };
        let end = stride
            .checked_mul(rows.saturating_sub(1))
            .and_then(|last| last.checked_add(offset)?.checked_add(row));
        if !fits || stride < row || end.is_none_or(|end| end > len) {
            return false;
        }
        for (y, line) in pixels.chunks_exact(row).enumerate() {
            let at = ptr.wrapping_add(offset + y * stride).cast::<[u8; 4]>();
            for (x, &[r, g, b, a]) in line.as_chunks::<4>().0.iter().enumerate() {
                // SAFETY: `ptr` maps `len` bytes of the client's pool for the length of this
                // callback, and the four of pixel `x` are within the row, which ends within them
                // (checked above); an array of bytes needs no alignment. No reference into the
                // pool is made, so the client writing it meanwhile cannot break aliasing; at
                // worst it reads a torn frame of its own making.
                unsafe { at.wrapping_add(x).write([b, g, r, a]) };
            }
        }
        true
    })?;
    Ok(copied)
}
