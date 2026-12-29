//! A window's picture for the launcher's preview (doc_launcher.md, LA6), and every output's for
//! the portal's screenshot (doc_portal.md, PT8), through ext-image-copy-capture-v1 into a
//! shared-memory buffer: the pixels as the compositor wrote them.

use std::fs::{File, OpenOptions};
use std::future::poll_fn;
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::task::{Poll, Waker};
use std::time::Duration;

use wayland_client::globals::GlobalList;
use wayland_client::protocol::{wl_buffer, wl_shm, wl_shm_pool};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::ZxdgOutputV1;

use crate::connection::{bind, fresh, Client, Error, State};
use crate::model::WindowId;
use crate::unit;

mod outputs;
pub use outputs::OutputPicture;

/// A frame takes one repaint; a window that is not repainted in time is shown without
/// its picture.
const TIMEOUT: Duration = Duration::from_millis(500);
/// The longest side of a picture, the compositor's own bound (`MAX_SIDE` of athanor-sulphur's
/// `capture.rs`): it offers no capture of a longer one.
const MAX_SIDE: u32 = 8192;
/// The whole buffer of a window or a workspace, a preview in a client whose unit bounds its
/// memory: 4096 × 4096 pixels of 4 bytes, and a 5K window fits.
const PREVIEW_BYTES: u32 = 4096 * 4096 * 4;
/// The whole buffer of an output, a screenshot at the size of its mode: any the compositor
/// captures, an 8K screen's among them.
const OUTPUT_BYTES: u32 = MAX_SIDE * MAX_SIDE * 4;

/// The layout of a picture's pixels: four bytes each, named as wl_shm names them, the bytes of
/// a little-endian 32-bit word, so that [`PixelFormat::Argb8888`] holds blue, green, red and
/// alpha in that order. The colour is premultiplied by the alpha; an `X` format has no alpha,
/// and its fourth byte means nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Argb8888,
    Xrgb8888,
    Abgr8888,
    Xbgr8888,
}

/// A window's picture, as large as the window: `height` rows of `stride` bytes, of which the
/// first `width` pixels of [`PixelFormat`] are the picture.
#[derive(Clone, Debug)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
    pub bytes: Vec<u8>,
}

/// One capture in flight. Dropping it destroys its protocol objects.
pub(crate) struct Pending {
    /// A window's capture ends with the window: it is dropped when the toplevel closes, so no
    /// object of the capture outlives the handle it was made from. `None` for an output's and
    /// a workspace's.
    pub(crate) window: Option<WindowId>,
    source: ExtImageCaptureSourceV1,
    session: ExtImageCopyCaptureSessionV1,
    /// An output's logical position and size, from its `zxdg_output_v1`.
    xdg_output: Option<ZxdgOutputV1>,
    position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
    transform: u32,
    size: Option<(u32, u32)>,
    format: Option<wl_shm::Format>,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    buffer: Option<Shm>,
    result: Option<Result<Picture, Error>>,
    waker: Option<Waker>,
}

/// What a finished capture holds.
struct Taken {
    picture: Picture,
    transform: u32,
    position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
}

struct Shm {
    file: File,
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
    width: u32,
    height: u32,
    stride: u32,
    len: u32,
}

impl Pending {
    /// Asks for a session on `source`, the pointer left out of its frames (PT8).
    fn new(
        window: Option<WindowId>,
        source: ExtImageCaptureSourceV1,
        manager: &ExtImageCopyCaptureManagerV1,
        xdg_output: Option<ZxdgOutputV1>,
        id: u64,
        qh: &QueueHandle<State>,
    ) -> Pending {
        let session = manager.create_session(&source, Options::empty(), qh, id);
        Pending {
            window,
            source,
            session,
            xdg_output,
            position: None,
            logical_size: None,
            transform: 0,
            size: None,
            format: None,
            frame: None,
            buffer: None,
            result: None,
            waker: None,
        }
    }

    fn max_bytes(&self) -> u32 {
        if self.xdg_output.is_some() {
            OUTPUT_BYTES
        } else {
            PREVIEW_BYTES
        }
    }

    pub(crate) fn finish(&mut self, result: Result<Picture, Error>) {
        self.result.get_or_insert(result);
        self.wake();
    }

    /// Wakes the waiting call without a result: it reports the capture as lost.
    pub(crate) fn wake(&mut self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// Destroys the objects in the reverse of their creation: frame, buffer, pool, session,
/// source, and an output's `zxdg_output_v1`.
impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        if let Some(shm) = self.buffer.take() {
            shm.buffer.destroy();
            shm.pool.destroy();
        }
        self.session.destroy();
        self.source.destroy();
        if let Some(xdg_output) = self.xdg_output.take() {
            xdg_output.destroy();
        }
    }
}

/// How much a shared-memory format is preferred; 0 for one a [`Picture`] cannot hold.
fn rank(format: wl_shm::Format) -> u8 {
    match format {
        wl_shm::Format::Argb8888 | wl_shm::Format::Abgr8888 => 2,
        wl_shm::Format::Xrgb8888 | wl_shm::Format::Xbgr8888 => 1,
        _ => 0,
    }
}

fn pixel_format(format: wl_shm::Format) -> Option<PixelFormat> {
    match format {
        wl_shm::Format::Argb8888 => Some(PixelFormat::Argb8888),
        wl_shm::Format::Xrgb8888 => Some(PixelFormat::Xrgb8888),
        wl_shm::Format::Abgr8888 => Some(PixelFormat::Abgr8888),
        wl_shm::Format::Xbgr8888 => Some(PixelFormat::Xbgr8888),
        _ => None,
    }
}

/// Stride and length of a buffer of 4-byte pixels, or `None` when it is empty, longer than
/// `max_bytes` or has a side over [`MAX_SIDE`], which keeps both below `i32::MAX`.
fn layout(width: u32, height: u32, max_bytes: u32) -> Option<(u32, u32)> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return None;
    }
    let stride = width.checked_mul(4)?;
    let len = stride.checked_mul(height)?;
    (len <= max_bytes).then_some((stride, len))
}

/// An unlinked file in `dir` when the caller set one (`Client::set_capture_dir`), else in
/// `$XDG_RUNTIME_DIR/athanor`, private to this process and the compositor. That directory is
/// the one every confined shell program may write: the bar and the launcher create it before
/// they confine themselves, and their Landlock rulesets grant it and nothing else of the
/// runtime directory.
fn shm_file(len: u32, dir: Option<&Path>) -> std::io::Result<File> {
    let dir = match dir {
        Some(dir) => dir.to_path_buf(),
        None => shell_dir()?,
    };
    let path = dir.join(format!("capture-{}", unit::random()));
    // Shared memory, not state: a new file, unlinked at once.
    // nosemgrep: state-write-outside-atomic
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    std::fs::remove_file(&path)?;
    file.set_len(u64::from(len))?;
    Ok(file)
}

fn shell_dir() -> std::io::Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "XDG_RUNTIME_DIR is not set to an absolute path",
            )
        })?;
    crate::launch::runtime_subdir(&runtime)
}

/// The capture globals of a window, bound at the first capture (`Client::capture` or
/// `Client::capture_pixels`): a client that never captures never binds them. Every name of
/// them in this crate is in this file, but `ext_output_image_capture_source_manager_v1`,
/// which `outputs.rs` holds (`verify.py allow-list` derives the grants of each file by the
/// entry points a binary calls).
#[derive(Default)]
pub(crate) struct Globals {
    sources: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    outputs: outputs::Globals,
    image_copy: Option<ExtImageCopyCaptureManagerV1>,
    /// Where the capture buffers are created, when not the shell's directory.
    dir: Option<PathBuf>,
}

/// A capture global, bound at the first capture that needs it. One the compositor does not
/// offer is looked for again at the next capture.
fn bound<I>(
    slot: &mut Option<I>,
    globals: &GlobalList,
    qh: &QueueHandle<State>,
    versions: std::ops::RangeInclusive<u32>,
) -> Option<I>
where
    I: Proxy + Clone + 'static,
    State: Dispatch<I, ()>,
{
    if slot.is_none() {
        *slot = bind(globals, qh, versions);
    }
    slot.clone()
}

/// The copy manager, bound at the first capture, where `wl_shm` takes its buffers.
pub(crate) fn copy_manager(
    state: &mut State,
    registry: &GlobalList,
    qh: &QueueHandle<State>,
) -> Result<ExtImageCopyCaptureManagerV1, Error> {
    let manager = bound(&mut state.globals.capture.image_copy, registry, qh, 1..=1)
        .ok_or(Error::Unavailable("ext_image_copy_capture_manager_v1"))?;
    if state.globals.shm.is_none() {
        return Err(Error::Unavailable("wl_shm"));
    }
    Ok(manager)
}

/// Ends a capture, whichever way its call ends.
struct Forget<'a> {
    client: &'a Client,
    id: u64,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        match self.client.inner.state.try_borrow_mut() {
            Ok(mut state) => {
                state.captures.remove(&self.id);
            }
            Err(_) => tracing::warn!("a capture could not be ended while the state was in use"),
        }
    }
}

impl Client {
    /// The picture of a window, as large as the window: its pixels as the compositor wrote
    /// them.
    pub async fn capture_pixels(&self, window: WindowId) -> Result<Picture, Error> {
        self.live()?;
        let (source, manager) = {
            let mut state = self.inner.state.borrow_mut();
            let state = &mut *state;
            let toplevel = state
                .toplevels
                .get(&window)
                .ok_or(Error::NoWindow)?
                .ext
                .clone();
            let (registry, qh) = (&self.inner.registry, &self.inner.qh);
            let sources = bound(&mut state.globals.capture.sources, registry, qh, 1..=1).ok_or(
                Error::Unavailable("ext_foreign_toplevel_image_capture_source_manager_v1"),
            )?;
            let manager = copy_manager(state, registry, qh)?;
            (sources.create_source(&toplevel, qh, ()), manager)
        };
        self.capture_from(Some(window), source, &manager).await
    }

    /// Captures `source` once, a capture that ends with `window` when one is named, and destroys
    /// the source with it.
    pub(crate) async fn capture_from(
        &self,
        window: Option<WindowId>,
        source: ExtImageCaptureSourceV1,
        manager: &ExtImageCopyCaptureManagerV1,
    ) -> Result<Picture, Error> {
        let id = fresh();
        let pending = Pending::new(window, source, manager, None, id, &self.inner.qh);
        self.inner.state.borrow_mut().captures.insert(id, pending);
        // Removes the capture when the call ends or is dropped before it does.
        let guard = Forget { client: self, id };
        let answer = self.taken(id, TIMEOUT).await;
        // Destroys the frame, the buffer, the session and the source.
        drop(guard);
        self.flush()?;
        answer.map(|taken| taken.picture)
    }

    /// Creates the capture buffers beneath `dir`, a directory the caller may write, rather
    /// than beneath `$XDG_RUNTIME_DIR/athanor`.
    pub fn set_capture_dir(&self, dir: PathBuf) {
        self.inner.state.borrow_mut().globals.capture.dir = Some(dir);
    }

    /// Waits for capture `id` to finish, for at most `timeout`.
    async fn taken(&self, id: u64, timeout: Duration) -> Result<Taken, Error> {
        self.flush()?;
        let answer = glib::future_with_timeout(
            timeout,
            poll_fn(|cx| {
                let mut state = self.inner.state.borrow_mut();
                let Some(pending) = state.captures.get_mut(&id) else {
                    return Poll::Ready(Err(Error::Capture("the capture was lost")));
                };
                match pending.result.take() {
                    Some(result) => Poll::Ready(result.map(|picture| Taken {
                        picture,
                        transform: pending.transform,
                        position: pending.position,
                        logical_size: pending.logical_size,
                    })),
                    None => {
                        pending.waker = Some(cx.waker().clone());
                        Poll::Pending
                    }
                }
            }),
        )
        .await;
        answer.unwrap_or(Err(Error::Capture("the compositor did not answer in time")))
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, u64> for State {
    fn event(
        state: &mut State,
        session: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        id: &u64,
        _: &Connection,
        qh: &QueueHandle<State>,
    ) {
        let shm = state.globals.shm.clone();
        let dir = state.globals.capture.dir.clone();
        let Some(pending) = state.captures.get_mut(id) else {
            return;
        };
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                pending.size = Some((width, height));
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat {
                format: WEnum::Value(format),
            } => {
                if rank(format) > pending.format.map_or(0, rank) {
                    pending.format = Some(format);
                }
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                if pending.frame.is_some() {
                    return;
                }
                let (Some((width, height)), Some(format), Some(shm)) =
                    (pending.size, pending.format, shm)
                else {
                    pending.finish(Err(Error::Capture(
                        "no shared-memory format a picture can hold",
                    )));
                    return;
                };
                let Some((stride, len)) = layout(width, height, pending.max_bytes()) else {
                    pending.finish(Err(Error::Capture("the picture is too large")));
                    return;
                };
                let file = match shm_file(len, dir.as_deref()) {
                    Ok(file) => file,
                    Err(err) => {
                        tracing::warn!("the capture buffer was not created: {err}");
                        pending.finish(Err(Error::Capture("no buffer")));
                        return;
                    }
                };
                // `layout` bounds every value below i32::MAX.
                let pool = shm.create_pool(file.as_fd(), len as i32, qh, ());
                let buffer = pool.create_buffer(
                    0,
                    width as i32,
                    height as i32,
                    stride as i32,
                    format,
                    qh,
                    (),
                );
                let frame = session.create_frame(qh, *id);
                frame.attach_buffer(&buffer);
                frame.damage_buffer(0, 0, width as i32, height as i32);
                frame.capture();
                pending.frame = Some(frame);
                pending.buffer = Some(Shm {
                    file,
                    pool,
                    buffer,
                    width,
                    height,
                    stride,
                    len,
                });
            }
            ext_image_copy_capture_session_v1::Event::Stopped => {
                pending.finish(Err(Error::Capture("the window or the output went away")));
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, u64> for State {
    fn event(
        state: &mut State,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<State>,
    ) {
        let Some(pending) = state.captures.get_mut(id) else {
            return;
        };
        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => {
                let result = match (&pending.buffer, pending.format.and_then(pixel_format)) {
                    (Some(shm), Some(format)) => {
                        let mut bytes = vec![0; shm.len as usize];
                        match shm.file.read_exact_at(&mut bytes, 0) {
                            Ok(()) => Ok(Picture {
                                width: shm.width,
                                height: shm.height,
                                stride: shm.stride,
                                format,
                                bytes,
                            }),
                            Err(err) => {
                                tracing::warn!("the capture buffer was not read: {err}");
                                Err(Error::Capture("the buffer could not be read"))
                            }
                        }
                    }
                    _ => Err(Error::Capture("a frame without a buffer")),
                };
                pending.finish(result);
            }
            ext_image_copy_capture_frame_v1::Event::Transform { transform } => {
                pending.transform = match transform {
                    WEnum::Value(transform) => transform.into(),
                    WEnum::Unknown(transform) => transform,
                };
            }
            ext_image_copy_capture_frame_v1::Event::Failed { .. } => {
                pending.finish(Err(Error::Capture("the compositor refused the frame")));
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(State: ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ExtImageCaptureSourceV1);
delegate_noop!(State: wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_buffer::WlBuffer);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::tests::{connect, TOPLEVEL_LIST};

    const OFFERED: &[&str] = &[
        TOPLEVEL_LIST,
        "ext_foreign_toplevel_image_capture_source_manager_v1",
        "ext_image_copy_capture_manager_v1",
        "athanor_toplevel_actions_v1",
    ];

    /// Least privilege: a client that watches the windows but never captures or acts never binds
    /// the capture globals or the window actions, even where the compositor offers them; only
    /// `Client::capture` and `Client::window_actions` bind them.
    #[test]
    fn connecting_binds_no_capture_global_and_no_window_action() {
        let _context = crate::MAIN_CONTEXT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_connection, client, bound) = connect(OFFERED);
        client.watch_windows().expect("watch the windows");
        let bound = bound.lock().expect("lock").clone();
        assert!(bound.iter().any(|i| i == TOPLEVEL_LIST), "{bound:?}");
        assert!(
            !OFFERED[1..].iter().any(|c| bound.iter().any(|i| i == c)),
            "{bound:?}"
        );
        drop(client);
    }

    /// A caller that captures binds both capture globals the compositor offers, once across
    /// its captures, and one that acts binds the window actions once across its actions.
    /// Without `wl_shm` each capture then stops before it asks for a frame.
    #[test]
    fn capturing_and_acting_bind_each_global_once() {
        let _context = crate::MAIN_CONTEXT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (connection, client, bound) = connect(OFFERED);
        client.watch_windows().expect("watch the windows");
        let window = *client
            .inner
            .state
            .borrow()
            .toplevels
            .keys()
            .next()
            .expect("a window");
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        for _ in 0..2 {
            let mut capture = std::pin::pin!(client.capture_pixels(window));
            let answer = std::future::Future::poll(capture.as_mut(), &mut context);
            assert!(
                matches!(answer, Poll::Ready(Err(Error::Unavailable("wl_shm")))),
                "{answer:?}"
            );
        }
        for _ in 0..2 {
            client.window_actions().minimize(window).expect("minimize");
        }
        client.flush().expect("flush");
        connection.roundtrip().expect("roundtrip");
        let bound = bound.lock().expect("lock").clone();
        for global in &OFFERED[1..] {
            assert_eq!(bound.iter().filter(|i| i == global).count(), 1, "{bound:?}");
        }
        drop(client);
    }

    /// The output capture globals are bound by the first `capture_outputs`, once across
    /// calls, never at connection; a compositor without one is named in the error. Without
    /// `wl_shm` each call stops before it asks for a frame.
    #[test]
    fn capturing_the_outputs_binds_their_globals_once_and_only_then() {
        const OUTPUT_GLOBALS: &[&str] = &[
            "ext_output_image_capture_source_manager_v1",
            "ext_image_copy_capture_manager_v1",
            "zxdg_output_manager_v1",
        ];
        let _context = crate::MAIN_CONTEXT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (connection, client, bound) = connect(&[
            "wl_output",
            "ext_output_image_capture_source_manager_v1",
            "ext_image_copy_capture_manager_v1",
            "zxdg_output_manager_v1",
        ]);
        connection.roundtrip().expect("roundtrip");
        let at_connection = bound.lock().expect("lock").clone();
        assert!(
            !OUTPUT_GLOBALS
                .iter()
                .any(|g| at_connection.iter().any(|i| i == g)),
            "{at_connection:?}"
        );
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        for _ in 0..2 {
            let mut capture = std::pin::pin!(client.capture_outputs());
            let answer = std::future::Future::poll(capture.as_mut(), &mut context);
            assert!(
                matches!(answer, Poll::Ready(Err(Error::Unavailable("wl_shm")))),
                "{answer:?}"
            );
        }
        connection.roundtrip().expect("roundtrip");
        let bound = bound.lock().expect("lock").clone();
        for global in OUTPUT_GLOBALS {
            assert_eq!(bound.iter().filter(|i| i == global).count(), 1, "{bound:?}");
        }
        drop(client);

        let (_connection, client, _bound) =
            connect(&["wl_output", "ext_image_copy_capture_manager_v1"]);
        let mut capture = std::pin::pin!(client.capture_outputs());
        let answer = std::future::Future::poll(capture.as_mut(), &mut context);
        assert!(
            matches!(
                answer,
                Poll::Ready(Err(Error::Unavailable(
                    "ext_output_image_capture_source_manager_v1"
                )))
            ),
            "{answer:?}"
        );
    }

    #[test]
    fn alpha_formats_come_first_and_unknown_ones_are_ignored() {
        assert!(rank(wl_shm::Format::Argb8888) > rank(wl_shm::Format::Xrgb8888));
        assert!(rank(wl_shm::Format::Abgr8888) > rank(wl_shm::Format::Xbgr8888));
        assert_eq!(rank(wl_shm::Format::Rgb565), 0);
        assert_eq!(
            pixel_format(wl_shm::Format::Argb8888),
            Some(PixelFormat::Argb8888)
        );
        assert_eq!(pixel_format(wl_shm::Format::Rgb565), None);
        // Every format ranked is one a picture holds.
        for format in [
            wl_shm::Format::Argb8888,
            wl_shm::Format::Xrgb8888,
            wl_shm::Format::Abgr8888,
            wl_shm::Format::Xbgr8888,
        ] {
            assert!(
                rank(format) > 0 && pixel_format(format).is_some(),
                "{format:?}"
            );
        }
    }

    #[test]
    fn a_buffer_is_bounded() {
        for max in [PREVIEW_BYTES, OUTPUT_BYTES] {
            assert_eq!(layout(1920, 1080, max), Some((7680, 7680 * 1080)));
            assert_eq!(layout(5120, 2880, max), Some((20480, 20480 * 2880)));
            assert_eq!(layout(0, 1080, max), None);
            assert_eq!(layout(MAX_SIDE + 1, 10, max), None);
            assert_eq!(layout(10, MAX_SIDE + 1, max), None);
            assert_eq!(layout(u32::MAX, u32::MAX, max), None);
        }
        assert!(layout(4096, 4096, PREVIEW_BYTES).is_some());
        assert_eq!(layout(4096, 4097, PREVIEW_BYTES), None, "over the byte cap");
    }

    /// A screenshot takes every screen the compositor captures: 6K, 8K and the largest, turned
    /// or not, whose length still fits the `i32` of a pool.
    #[test]
    fn an_output_of_any_size_the_compositor_captures_fits() {
        for (width, height) in [
            (6016, 3384),
            (7680, 4320),
            (4320, 7680),
            (MAX_SIDE, MAX_SIDE),
        ] {
            let len = width * 4 * height;
            assert_eq!(
                layout(width, height, OUTPUT_BYTES),
                Some((width * 4, len)),
                "{width} x {height}"
            );
            assert!(i32::try_from(len).is_ok());
        }
    }
}
