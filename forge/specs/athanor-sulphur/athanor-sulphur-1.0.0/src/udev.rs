//! The DRM backend (doc_own_stack.md, C1 task 8), after Smithay's anvil: the compositor runs in
//! a session of the seat through libseat, draws each monitor of the seat's primary GPU through
//! KMS, and reads input through libinput. A monitor plugged in or out adds or removes its
//! output; a switch to another virtual terminal pauses the session, and the switch back resumes
//! it and draws every output again. An output draws only when something may have changed (a
//! client's request or commit, input, an output or the lock), at most once a refresh, and not
//! at all while idle.

use crate::a11y::Look;
use crate::background_effect::{Blurred, Origin};
use crate::capture::{Pointer, Target};
use crate::cursor::{pointer_on, Cursor, PointerElement};
use crate::drm_lease::{Ended, Held, Lease};
use crate::headless::{gles, report_frame_times};
use crate::input_settings;
use crate::look::FilterElement;
use crate::marks::{surface_elements, Marks, Stacked, SurfaceElement};
use crate::output_management::{set_can_sync, Step};
use crate::state::{Backend, State, BACKGROUND, FRAME_THROTTLE};
use crate::Error;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::Fourcc;
use smithay::backend::drm::compositor::{
    FrameError, FrameFlags, PrimaryPlaneElement, RenderFrameError,
};
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::output::{
    DrmOutput, DrmOutputManager, DrmOutputManagerError, DrmOutputRenderElements,
};
use smithay::backend::drm::{
    DrmAccessError, DrmDevice, DrmDeviceFd, DrmError, DrmEvent, DrmEventMetadata, DrmEventTime,
    DrmNode, NodeType, Planes, VrrSupport,
};
use smithay::backend::input::InputEvent;
use smithay::backend::libinput::{
    LibinputInputBackend, LibinputSessionInterface, PointerScrollAxis,
};
use smithay::backend::renderer::damage::Error as DamageError;
use smithay::backend::renderer::element::utils::RescaleRenderElement;
use smithay::backend::renderer::element::{Element as _, Kind, RenderElementStates};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::multigpu::gbm::GbmGlesBackend;
use smithay::backend::renderer::multigpu::GpuManager;
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::ImportDma;
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev::{primary_gpu, UdevBackend, UdevEvent};
use smithay::backend::SwapBuffersError;
use smithay::desktop::layer_map_for_output;
use smithay::desktop::utils::OutputPresentationFeedback;
use smithay::desktop::Window;
use smithay::input::keyboard::LedState;
use smithay::output::{Mode, Output};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, RegistrationToken};
use smithay::reexports::drm::control::atomic::AtomicModeReq;
use smithay::reexports::drm::control::{
    connector, crtc, from_u32, plane, property, AtomicCommitFlags, Device as ControlDevice,
    ModeTypeFlags, ResourceHandle,
};
use smithay::reexports::drm::node::node_path;
use smithay::reexports::drm::Device as _;
use smithay::reexports::input::event::gesture::{
    GestureHoldEvent, GesturePinchEvent, GestureSwipeEvent,
};
use smithay::reexports::input::event::{
    DeviceEvent, EventTrait, GestureEvent, KeyboardEvent, PointerEvent, SwitchEvent,
    TabletToolEvent, TouchEvent,
};
use smithay::reexports::input::{
    Device as InputDevice, DeviceCapability, Event as LibinputEvent, Led, Libinput,
};
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::{DeviceFd, Physical, Point, Scale, Transform};
use smithay::wayland::dmabuf::DmabufFeedbackBuilder;
use smithay::wayland::drm_lease::{
    DrmLease, DrmLeaseBuilder, DrmLeaseHandler, DrmLeaseRequest, DrmLeaseState, LeaseRejected,
};
use smithay::wayland::drm_syncobj::{supports_syncobj_eventfd, DrmSyncobjState};
use smithay::wayland::presentation::Refresh;
use smithay_drm_extras::drm_scanner::{DrmScanEvent, DrmScanner};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The formats tried for each output's swapchain, in order: 8 bits a channel.
// ponytail: no 10-bit formats; anvil tries them first when a monitor needs deep colour.
const COLOR_FORMATS: [Fourcc; 2] = [Fourcc::Abgr8888, Fourcc::Argb8888];

type Gpus = GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>;
type Allocator = GbmAllocator<DrmDeviceFd>;
type Exporter = GbmFramebufferExporter<DrmDeviceFd>;
type Heads = DrmOutputManager<Allocator, Exporter, OutputPresentationFeedback, DrmDeviceFd>;
type HeadOutput = DrmOutput<Allocator, Exporter, OutputPresentationFeedback, DrmDeviceFd>;

smithay::backend::renderer::element::render_elements! {
    Element<=GlesRenderer>;
    Space=Stacked<GlesRenderer>,
    Surface=SurfaceElement<GlesRenderer>,
    Pointer=PointerElement<GlesRenderer>,
}

impl Origin for Element {
    fn origin(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        match self {
            Element::Space(stacked) => stacked.origin(scale),
            _ => self.geometry(scale).loc,
        }
    }
}

// The frame as the magnifier and the colour filters show it: the elements, with the blur under
// each blur region (`background_effect.rs`), scaled, or the whole frame drawn offscreen and
// shown through the colour pass (`look.rs`).
smithay::backend::renderer::element::render_elements! {
    Frame<=GlesRenderer>;
    Zoomed=RescaleRenderElement<Blurred<GlesRenderer, Element>>,
    Filtered=FilterElement<GlesTexture>,
}

/// The session, the GPU and its monitors, and the input devices.
// ponytail: the seat's primary GPU only; a second GPU, and its monitors, are not used.
pub struct Drm {
    session: LibSeatSession,
    libinput: Libinput,
    gpus: Gpus,
    /// The GPU's render node, which draws.
    render_node: DrmNode,
    /// The GPU's primary node, whose udev events say a monitor came or went.
    node: DrmNode,
    heads: Heads,
    scanner: DrmScanner,
    outputs: HashMap<crtc::Handle, Head>,
    /// The monitors that could not be set up, with the modes and the CRTC they failed with, and
    /// whether the GPU refused them (`NotSetUp`).
    failed: HashMap<connector::Handle, ((connector::Info, crtc::Handle), bool)>,
    /// The EDID faults already warned of, per connector, so a rescan logs them at debug.
    edid_faults: HashSet<(connector::Handle, EdidFault)>,
    /// The overlay planes are left alone on NVIDIA's driver, as anvil does.
    nvidia: bool,
    /// The input devices, to which `input.toml` applies (decision 38); those that can tap are
    /// the touchpads the touchpad key turns off and on (D16).
    devices: Vec<InputDevice>,
    /// The lease device of decision 36, when the GPU's primary node could be offered.
    leasing: Option<DrmLeaseState>,
    /// The connectors offered for lease, those marked `non-desktop`, with the CRTC of each.
    leasable: HashMap<connector::Handle, Offer>,
}

/// What a scheduled draw of an output is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wake {
    /// A draw that is due.
    Draw,
    /// The frame callbacks of a surface shown on no output, at `FRAME_THROTTLE`: a request to
    /// draw does not wait for it.
    Throttle,
}

/// The EDID of a connector: the bytes of its "EDID" blob property, `None` when it has none
/// (a monitor that does not answer, or a virtual connector).
fn read_edid(
    device: &impl ControlDevice,
    connector: connector::Handle,
) -> std::io::Result<Option<Vec<u8>>> {
    let set = device.get_properties(connector)?;
    let (handles, values) = set.as_props_and_values();
    // A property that cannot be described is skipped: it may not be the EDID. When none turns
    // out to be the EDID, the last such error is the failure, since it may have been its own.
    let mut unreadable = None;
    for (handle, raw) in handles.iter().zip(values) {
        let info = match device.get_property(*handle) {
            Ok(info) => info,
            Err(error) => {
                unreadable = Some(error);
                continue;
            }
        };
        if info.name() != c"EDID" {
            continue;
        }
        return match info.value_type().convert_value(*raw) {
            // A zero blob id is "no blob".
            property::Value::Blob(id) if id != 0 => device.get_property_blob(id).map(Some),
            _ => Ok(None),
        };
    }
    unreadable.map_or(Ok(None), Err)
}

/// The two ways a connector's EDID can fail, each logged once per connector.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum EdidFault {
    Unreadable,
    Invalid,
}

/// Whether `fault` of `connector` is new, and so deserves a warning; a scan that finds it
/// again logs at debug.
fn first_fault(
    seen: &mut HashSet<(connector::Handle, EdidFault)>,
    connector: connector::Handle,
    fault: EdidFault,
) -> bool {
    seen.insert((connector, fault))
}

/// The EDID of `connector`, or none when it has no blob or cannot be read, which is logged.
fn edid_of(
    device: &impl ControlDevice,
    connector: connector::Handle,
    name: &str,
    seen: &mut HashSet<(connector::Handle, EdidFault)>,
) -> Option<Vec<u8>> {
    match read_edid(device, connector) {
        Ok(edid) => edid,
        Err(error) => {
            if first_fault(seen, connector, EdidFault::Unreadable) {
                tracing::warn!(%error, output = name, "the EDID of a monitor could not be read");
            } else {
                tracing::debug!(%error, output = name, "the EDID of a monitor could not be read");
            }
            None
        }
    }
}

/// Whether `read`, the identity in the EDID of the connector that `output` shows, names another
/// monitor than the one `output` was set up for. An EDID missing on either side says nothing: a
/// monitor whose EDID fails once, at its set-up or since, is not taken down for it.
fn is_another_monitor(output: &Output, read: Option<athanor_edid::Identity>) -> bool {
    use crate::output_state::Identity;
    match (Identity::of(output), read.map(Identity::from)) {
        (shown @ Identity::Edid { .. }, Some(read)) => shown != read,
        _ => false,
    }
}

/// The output of `connector`, reporting the make, model and serial in its EDID
/// (`athanor-edid`, so the strings equal athanor-osd's), or today's placeholder when the
/// connector has no EDID blob, it cannot be read, or it does not parse.
fn connector_output(
    device: &impl ControlDevice,
    connector: connector::Handle,
    name: &str,
    seen: &mut HashSet<(connector::Handle, EdidFault)>,
    mode: Mode,
) -> Output {
    let edid = edid_of(device, connector, name, seen);
    output_of(edid.as_deref(), name, connector, seen, mode)
}

/// The output that `edid` describes, drawn at `mode`: what `set_up` hands the clients.
pub(crate) fn output_of(
    edid: Option<&[u8]>,
    name: &str,
    connector: connector::Handle,
    seen: &mut HashSet<(connector::Handle, EdidFault)>,
    mode: Mode,
) -> Output {
    let read = identity_of(edid, name, connector, seen);
    let identity = read
        .clone()
        .unwrap_or_else(|| crate::state::placeholder_identity("DRM"));
    let output = crate::state::build_output(
        name,
        &identity,
        mode.size,
        mode.refresh,
        Transform::Normal,
        1.0,
    );
    // The state file keys a monitor by its EDID only when one was read (ADR-0159).
    if read.is_some() {
        output
            .user_data()
            .insert_if_missing(|| crate::output_state::EdidRead);
    }
    output
}

/// `edid` as an identity, or none when there is none or it is not valid.
fn identity_of(
    edid: Option<&[u8]>,
    name: &str,
    connector: connector::Handle,
    seen: &mut HashSet<(connector::Handle, EdidFault)>,
) -> Option<athanor_edid::Identity> {
    athanor_edid::parse(edid?)
        .inspect_err(|error| {
            if first_fault(seen, connector, EdidFault::Invalid) {
                tracing::warn!(%error, output = name, "the EDID of a monitor is not valid");
            } else {
                tracing::debug!(%error, output = name, "the EDID of a monitor is not valid");
            }
        })
        .ok()
}

/// A monitor: the output and what draws it.
struct Head {
    output: Output,
    drm_output: HeadOutput,
    /// What its frames and VBlanks amount to.
    frames: Frames,
    /// The next draw, when one is scheduled, and what it is for.
    timer: Option<(RegistrationToken, Wake)>,
    /// Whether its draws keep failing, so that the log says so once (`FailureLog`).
    failing: FailureLog,
    /// Something may have changed since the last draw (`request_redraw`).
    wanted: bool,
    /// The earliest next draw: six tenths of a period after a VBlank, and after a draw that had
    /// nothing new to show the next point of that phase (`after_nothing_new`).
    not_before: Option<Instant>,
    /// Whether it is on: an output the power client turned off draws nothing (`power_output`).
    powered: bool,
    /// Whether its last frame met decision 33's conditions for a torn flip (`tearing.rs`).
    tears: bool,
}

/// The connector of the monitor an output shows, so that a configuration finds it again.
struct DrmConnector(connector::Handle);

/// Lights `leds` on `device` and puts out the others, when it is a keyboard.
fn show_leds(device: &mut InputDevice, leds: Led) {
    if device.has_capability(DeviceCapability::Keyboard) {
        device.led_update(leds);
    }
}

/// The connector of the monitor `output` shows, if it shows one.
fn connector_of(output: &Output) -> Option<connector::Handle> {
    output
        .user_data()
        .get::<DrmConnector>()
        .map(|shown| shown.0)
}

/// Offers the modes of `connector` on `output`, and of the others only the one it shows.
fn offer_modes(output: &Output, connector: &connector::Info) {
    let offered: Vec<Mode> = connector
        .modes()
        .iter()
        .map(|&mode| Mode::from(mode))
        .collect();
    for mode in output.modes() {
        if !offered.contains(&mode) && output.current_mode() != Some(mode) {
            output.delete_mode(mode);
        }
    }
    for mode in offered {
        output.add_mode(mode);
    }
}

/// The mode an output keeps when its monitor's modes change: the one it shows while the monitor
/// still offers it, else the monitor's preferred one.
fn kept_mode(offered: &[Mode], current: Option<Mode>, preferred: Mode) -> Mode {
    current
        .filter(|mode| offered.contains(mode))
        .unwrap_or(preferred)
}

/// The mode of `connector` that `wanted` is, the preferred one first.
// ponytail: the first of the modes that read the same, interlaced or not; their flags when a
// client needs to tell them apart.
fn drm_mode(
    connector: &connector::Info,
    wanted: Mode,
) -> Option<smithay::reexports::drm::control::Mode> {
    let same = |mode: &smithay::reexports::drm::control::Mode| Mode::from(*mode) == wanted;
    preferred_mode(connector)
        .filter(same)
        .or_else(|| connector.modes().iter().copied().find(same))
}

/// A libinput event as `LibinputInputBackend` hands it to `State::process_input_event`, for the
/// devices, the switches, the gestures, the tablet tools, the touchscreens and the kinds that
/// handler acts on;
/// `None` for the rest, which it takes only as activity. A kind the handler starts to act on is added here as well (`State::take_queued_input`).
fn backend_event(event: LibinputEvent) -> Option<InputEvent<LibinputInputBackend>> {
    Some(match event {
        LibinputEvent::Device(DeviceEvent::Added(added)) => InputEvent::DeviceAdded {
            device: added.device(),
        },
        LibinputEvent::Device(DeviceEvent::Removed(removed)) => InputEvent::DeviceRemoved {
            device: removed.device(),
        },
        LibinputEvent::Switch(SwitchEvent::Toggle(event)) => InputEvent::SwitchToggle { event },
        LibinputEvent::Keyboard(KeyboardEvent::Key(event)) => InputEvent::Keyboard { event },
        LibinputEvent::Pointer(PointerEvent::Motion(event)) => InputEvent::PointerMotion { event },
        LibinputEvent::Pointer(PointerEvent::MotionAbsolute(event)) => {
            InputEvent::PointerMotionAbsolute { event }
        }
        LibinputEvent::Pointer(PointerEvent::Button(event)) => InputEvent::PointerButton { event },
        LibinputEvent::Pointer(PointerEvent::ScrollWheel(event)) => InputEvent::PointerAxis {
            event: PointerScrollAxis::Wheel(event),
        },
        LibinputEvent::Pointer(PointerEvent::ScrollFinger(event)) => InputEvent::PointerAxis {
            event: PointerScrollAxis::Finger(event),
        },
        LibinputEvent::Pointer(PointerEvent::ScrollContinuous(event)) => InputEvent::PointerAxis {
            event: PointerScrollAxis::Continuous(event),
        },
        LibinputEvent::Gesture(gesture) => match gesture {
            GestureEvent::Swipe(GestureSwipeEvent::Begin(event)) => {
                InputEvent::GestureSwipeBegin { event }
            }
            GestureEvent::Swipe(GestureSwipeEvent::Update(event)) => {
                InputEvent::GestureSwipeUpdate { event }
            }
            GestureEvent::Swipe(GestureSwipeEvent::End(event)) => {
                InputEvent::GestureSwipeEnd { event }
            }
            GestureEvent::Pinch(GesturePinchEvent::Begin(event)) => {
                InputEvent::GesturePinchBegin { event }
            }
            GestureEvent::Pinch(GesturePinchEvent::Update(event)) => {
                InputEvent::GesturePinchUpdate { event }
            }
            GestureEvent::Pinch(GesturePinchEvent::End(event)) => {
                InputEvent::GesturePinchEnd { event }
            }
            GestureEvent::Hold(GestureHoldEvent::Begin(event)) => {
                InputEvent::GestureHoldBegin { event }
            }
            GestureEvent::Hold(GestureHoldEvent::End(event)) => {
                InputEvent::GestureHoldEnd { event }
            }
            _ => return None,
        },
        LibinputEvent::Tablet(tablet) => match tablet {
            TabletToolEvent::Axis(event) => InputEvent::TabletToolAxis { event },
            TabletToolEvent::Proximity(event) => InputEvent::TabletToolProximity { event },
            TabletToolEvent::Tip(event) => InputEvent::TabletToolTip { event },
            TabletToolEvent::Button(event) => InputEvent::TabletToolButton { event },
            _ => return None,
        },
        LibinputEvent::Touch(touch) => match touch {
            TouchEvent::Down(event) => InputEvent::TouchDown { event },
            TouchEvent::Motion(event) => InputEvent::TouchMotion { event },
            TouchEvent::Up(event) => InputEvent::TouchUp { event },
            TouchEvent::Cancel(event) => InputEvent::TouchCancel { event },
            TouchEvent::Frame(event) => InputEvent::TouchFrame { event },
            _ => return None,
        },
        _ => return None,
    })
}

/// The path of the device's render node, from the names `entries` read in its sysfs directory
/// `sysfs` (`/sys/dev/char/<major>:<minor>/device/drm`) and the lookup `found` of
/// `drm::node::node_path`. None only when sysfs lists no `renderD*` entry for the device, as for
/// simpledrm, the display left when no GPU driver loads (#1462): the renderer then draws on the
/// primary node, where Mesa is expected, not yet observed, to draw in software (kms_swrast,
/// llvmpipe). A render node that sysfs lists and `/dev/dri` does not hold, as when the unit's
/// view of /dev hides it or udev has not created it yet, a sysfs directory that cannot be read,
/// and any other failure of the lookup are errors, and the backend does not start.
fn render_path(
    sysfs: &Path,
    entries: io::Result<Vec<String>>,
    found: io::Result<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    let entries =
        entries.map_err(|error| format!("{} cannot be read: {error}", sysfs.display()))?;
    let listed = entries.iter().find(|name| name.starts_with("renderD"));
    match (found, listed) {
        (Ok(path), _) => Ok(Some(path)),
        (Err(error), None) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        (Err(error), Some(name)) if error.kind() == io::ErrorKind::NotFound => Err(format!(
            "{} lists the render node {name}, but /dev/dri/{name} is missing: {error}",
            sysfs.display()
        )),
        (Err(error), _) => Err(format!(
            "the render node in {} cannot be found: {error}",
            sysfs.display()
        )),
    }
}

/// Starts the DRM backend in a new session of the seat, on the seat's primary GPU, with the
/// session's parts `plan` names.
pub fn start(
    event_loop: &mut EventLoop<'static, State>,
    display: Display<State>,
    plan: &[crate::Part],
) -> Result<State, Error> {
    let (mut session, notifier) = LibSeatSession::new()?;
    let seat = session.seat();
    let path = primary_gpu(&seat)?.ok_or_else(|| format!("no GPU on {seat}"))?;
    let node = DrmNode::from_path(&path)?;
    let sysfs = PathBuf::from(format!(
        "/sys/dev/char/{}:{}/device/drm",
        node.major(),
        node.minor()
    ));
    let entries = std::fs::read_dir(&sysfs).and_then(|dir| {
        dir.map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
            .collect()
    });
    let render_node = match render_path(&sysfs, entries, node_path(&node, NodeType::Render))? {
        Some(render) => DrmNode::from_path(render)?,
        None => {
            tracing::info!(
                gpu = %path.display(),
                "sysfs lists no render node: drawing on the primary node"
            );
            node
        }
    };
    let fd = session.open(
        &path,
        OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
    )?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    // Not reset: a reset turns off the monitors the greeter left lit, and an eDP panel then
    // takes more than a second to power off, wait out its power cycle and come back, a black
    // flash at every sign-in (#2007). The first commit of each output keeps its mode, and what
    // no output drives is turned off once they are set up (`turn_off_leftovers`). Legacy KMS
    // has no commit that turns the rest off at once, and is reset as before.
    let (mut device, drm_events) = DrmDevice::new(fd.clone(), false)?;
    if !device.is_atomic() {
        device.reset_state()?;
    }
    let gbm = GbmDevice::new(fd.clone())?;
    let nvidia = device.get_driver().is_ok_and(|driver| {
        let name = |s: &std::ffi::OsStr| s.to_string_lossy().to_lowercase().contains("nvidia");
        name(driver.name()) || name(driver.description())
    });

    let mut api = GbmGlesBackend::default();
    api.add_node(render_node, gbm.clone())?;
    let mut gpus = GpuManager::new(api)?;
    let renderer = gles(&mut gpus, &render_node)?;
    let render_formats = renderer.egl_context().dmabuf_render_formats().clone();
    let dmabuf_formats = renderer.dmabuf_formats();
    let pass = crate::look::prepare(renderer);
    let heads = DrmOutputManager::new(
        device,
        GbmAllocator::new(
            gbm.clone(),
            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
        ),
        GbmFramebufferExporter::new(gbm.clone(), render_node.into()),
        Some(gbm),
        COLOR_FORMATS,
        render_formats,
    );

    let mut libinput =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput
        .udev_assign_seat(&seat)
        .map_err(|()| format!("libinput could not take the devices of {seat}"))?;
    let udev = UdevBackend::new(&seat)?;

    let drm = Drm {
        session,
        libinput: libinput.clone(),
        gpus,
        render_node,
        node,
        heads,
        scanner: DrmScanner::new(),
        outputs: HashMap::new(),
        failed: HashMap::new(),
        edid_faults: HashSet::new(),
        nvidia,
        devices: Vec::new(),
        leasing: None,
        leasable: HashMap::new(),
    };
    let dh = display.handle();
    let mut state = State::new(event_loop, display, Backend::Drm(Box::new(drm)))?;
    if !pass {
        state.no_filter_pass();
    }
    // None of them in the greeter's mode (doc_own_stack.md OS21).
    if plan.contains(&crate::Part::SessionCalls) {
        state.session_calls = crate::session_calls::start(state.lock_epoch.clone());
    }
    if plan.contains(&crate::Part::KeyboardMonitor) {
        crate::keyboard_monitor::start(&event_loop.handle());
    }
    if plan.contains(&crate::Part::Eis) {
        crate::eis::start(&event_loop.handle());
    }
    tracing::info!(gpu = %path.display(), %render_node, %seat, nvidia, "drawing on the GPU through KMS");

    crate::wl_drm::global(&dh, render_node, &dmabuf_formats);
    let feedback = DmabufFeedbackBuilder::new(render_node.dev_id(), dmabuf_formats).build()?;
    state
        .dmabuf_state
        .create_global_with_default_feedback::<State>(&dh, &feedback);
    if supports_syncobj_eventfd(&fd) {
        state.syncobj_state = Some(DrmSyncobjState::new::<State>(&dh, fd));
        tracing::info!("explicit sync: linux-drm-syncobj-v1 on the GPU");
    } else {
        tracing::info!("explicit sync: none, the GPU cannot wait on a syncobj");
    }
    state.offer_leases(&dh);
    report_frame_times(event_loop, &mut state)?;

    let handle = event_loop.handle();
    handle
        .insert_source(drm_events, |event, metadata, state| match event {
            DrmEvent::VBlank(crtc) => state.vblank(crtc, metadata.as_ref()),
            DrmEvent::Error(error) => tracing::warn!(%error, "the GPU reported an error"),
        })
        .map_err(|e| e.error)?;
    handle
        .insert_source(LibinputInputBackend::new(libinput), |event, _, state| {
            state.track_devices(&event);
            state.process_input_event(event)
        })
        .map_err(|e| e.error)?;
    state.take_queued_input()?;
    handle
        .insert_source(notifier, |event, _, state| match event {
            SessionEvent::PauseSession => state.pause(),
            SessionEvent::ActivateSession => state.resume(),
        })
        .map_err(|e| e.error)?;
    handle
        .insert_source(udev, |event, _, state| match event {
            UdevEvent::Changed { device_id } => state.scan(device_id),
            UdevEvent::Added { device_id, path } => {
                tracing::info!(device_id, path = %path.display(), "a GPU was added; only the primary one is used")
            }
            UdevEvent::Removed { device_id } => state.gpu_removed(device_id),
        })
        .map_err(|e| e.error)?;

    let device_id = node.dev_id();
    state.scan(device_id);
    // A monitor the GPU refused on the state the greeter left (`reset_may_fix`), or a leftover
    // that cannot be turned off, has the state reset, as every start did before #2007, and the
    // monitors that failed set up again. A monitor no reset helps, as one with no mode, leaves
    // the panel the greeter lit as it is.
    let refused = matches!(&state.backend, Backend::Drm(drm)
        if drm.failed.values().any(|&(_, refused)| refused));
    let left = if refused {
        Err("the GPU refused a monitor on it".to_string())
    } else {
        state.turn_off_leftovers()
    };
    if let Err(error) = left {
        tracing::warn!(%error, "the state the GPU was left in is reset");
        state.reset_and_set_up()?;
    }
    // A monitor plugged in later is set up then; one plugged in that cannot be set up would
    // leave a compositor that shows nothing.
    if let Backend::Drm(drm) = &state.backend {
        // A display offered for lease is no monitor of the session.
        let plugged = drm.scanner.connectors().values().any(|info| {
            info.state() == connector::State::Connected
                && !drm.leasable.contains_key(&info.handle())
        });
        if drm.outputs.is_empty() && plugged {
            return Err("no monitor plugged in could be set up".into());
        }
    }
    Ok(state)
}

impl Drm {
    /// The GPU's render node, which draws.
    pub fn render_node(&self) -> DrmNode {
        self.render_node
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> Result<(), Error> {
        gles(&mut self.gpus, &self.render_node)?.import_dmabuf(dmabuf, None)?;
        Ok(())
    }

    /// Draws what a capture source names off screen and gives `take` its pixels
    /// (`capture::read_back`).
    pub fn read_back<O>(
        &mut self,
        what: &Target,
        space: &smithay::desktop::Space<Window>,
        marks: &Marks,
        pointer: Option<Pointer<'_>>,
        take: impl FnOnce(&[u8]) -> Result<O, Error>,
    ) -> Result<O, Error> {
        crate::capture::read_back::<_, GlesTexture, _>(
            gles(&mut self.gpus, &self.render_node)?,
            what,
            space,
            marks,
            pointer,
            take,
        )
    }
}

impl State {
    /// Ctrl+Alt+F`vt`: to that virtual terminal, which pauses the session. Nested or headless,
    /// there is none; while the session is paused, another terminal has the seat, and nothing
    /// here switches it.
    pub fn switch_vt(&mut self, vt: i32) {
        let Backend::Drm(drm) = &self.backend else {
            return;
        };
        let from = shown_vt();
        if !drm.session.is_active() || from == Some(vt) {
            return;
        }
        let Some(number) = self.leases_before_switch(from) else {
            return;
        };
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        if let Err(error) = drm.session.change_vt(vt) {
            tracing::warn!(%error, vt, "the virtual terminal could not be switched");
            self.leases.switch_failed();
            return;
        }
        // A switch that pauses nothing would refuse grants for the rest of the session: a while
        // after it, one that left its own terminal shown is over (`switch_settled`).
        let settled = Timer::from_duration(SWITCH_SETTLES);
        let timer = self.loop_handle.insert_source(settled, move |_, _, state| {
            let shown = shown_vt();
            let active = matches!(&state.backend, Backend::Drm(drm) if drm.session.is_active());
            if state.leases.switch_settled(number, shown, active) && active && shown.is_none() {
                tracing::error!(vt, "a switch of virtual terminal paused nothing, and the terminal shown cannot be read: no display is leased until the session resumes");
            }
            TimeoutAction::Drop
        });
        if let Err(error) = timer {
            tracing::error!(%error, "a switch of virtual terminal has no timer: no display is leased until the session resumes");
        }
    }

    /// Keeps the input devices, each given `input.toml` and, a keyboard, the seat's locks as it
    /// is added; a touchpad added while the touchpad key has turned them off starts off (D16).
    fn track_devices(&mut self, event: &InputEvent<LibinputInputBackend>) {
        let added = match event {
            InputEvent::DeviceAdded { .. } => Some((self.input_settings(), self.leds())),
            _ => None,
        };
        let off = self.touchpads_off;
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        match (event, added) {
            (InputEvent::DeviceAdded { device }, Some((settings, leds))) => {
                let mut device = device.clone();
                input_settings::apply(&mut device, &settings, off);
                show_leds(&mut device, leds);
                drm.devices.push(device);
            }
            (InputEvent::DeviceRemoved { device }, _) => {
                drm.devices.retain(|kept| kept != device);
            }
            _ => {}
        }
    }

    /// The seat's Num Lock, Caps Lock and Scroll Lock as a keyboard lights them; all off without
    /// a keyboard on the seat.
    fn leds(&self) -> Led {
        self.seat
            .get_keyboard()
            .map_or(Led::empty(), |keyboard| keyboard.led_state().into())
    }

    /// Shows `leds` on every keyboard (#1579): at the start, after each change of a lock and
    /// of the keymap. Nested or headless, there is none.
    pub(crate) fn show_leds(&mut self, leds: LedState) {
        let leds = Led::from(leds);
        #[cfg(test)]
        self.leds_shown.push(leds);
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        for device in &mut drm.devices {
            show_leds(device, leds);
        }
    }

    /// `input.toml` applied again to every input device. Nested or headless, there is none.
    pub(crate) fn apply_input_settings(&mut self) {
        let settings = self.input_settings();
        let off = self.touchpads_off;
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        for device in &mut drm.devices {
            input_settings::apply(device, &settings, off);
        }
    }

    /// The touchpad key (D16): every touchpad stops sending events, or starts again as the
    /// `state` of `input.toml` has it, for the session; cosmic-comp's setting of it is not read.
    /// The switch is the session's and is told to athanor-touchpad-v1's clients (doc_osd.md K2),
    /// nested or headless too, where there is no touchpad.
    pub(crate) fn toggle_touchpads(&mut self) {
        let settings = self.input_settings();
        self.touchpads_off = !self.touchpads_off;
        let off = self.touchpads_off;
        tracing::info!(off, "the touchpad key");
        self.send_touchpad_switch();
        let Backend::Drm(drm) = &mut self.backend else {
            tracing::debug!("no touchpads outside a session of the seat");
            return;
        };
        for device in &drm.devices {
            input_settings::switch(device, &settings, off);
        }
    }

    /// Whether the session is paused, another virtual terminal having the seat. Nested or
    /// headless, never.
    pub fn session_paused(&self) -> bool {
        matches!(&self.backend, Backend::Drm(drm) if !drm.session.is_active())
    }

    /// Something on screen may have changed: each output draws, at once or a refresh after its
    /// last frame, unless it draws already. While the session is paused nothing draws, and its
    /// resumption draws every output. Nested or headless, the backend draws on its own.
    // ponytail: every output, not only those the change shows on; per-output damage if the
    // extra empty draws of a second monitor show up in a profile.
    pub fn request_redraw(&mut self) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        if !drm.session.is_active() {
            return;
        }
        let now = Instant::now();
        let due: Vec<(crtc::Handle, Duration, Wake)> = drm
            .outputs
            .iter_mut()
            .filter_map(|(crtc, head)| {
                head.wanted = true;
                if !head.powered {
                    // Off, it only sends its surfaces' frame callbacks (`draw`).
                    return head
                        .timer
                        .is_none()
                        .then_some((*crtc, FRAME_THROTTLE, Wake::Throttle));
                }
                next_draw(head, now).map(|delay| (*crtc, delay, Wake::Draw))
            })
            .collect();
        for (crtc, delay, wake) in due {
            self.wake(crtc, delay, wake);
        }
    }

    /// The session is paused, on a switch to another virtual terminal: the GPU and the input
    /// devices are given up until it resumes.
    pub(crate) fn pause(&mut self) {
        // Decision 36: no lease is granted and the GPU is not touched until the resume; a switch
        // the compositor makes has ended the leases before it (`switch_vt`).
        self.pause_leases();
        if let Backend::Drm(drm) = &mut self.backend {
            tracing::info!("the session is paused");
            drm.libinput.suspend();
            drm.heads.pause();
            // Before the record of kept keys goes: suspending releases the keys still held, and
            // the release of a key the record kept, such as the F1 of Ctrl+Alt+F1, is swallowed
            // instead of reaching a client that never saw it pressed.
            if let Err(error) = self.take_queued_input() {
                self.fail(format!("libinput could not be read: {error}"));
            }
        }
        // A key kept before the switch is released on the other terminal, if at all: the record
        // would swallow the next release of that key (`key_input`).
        self.kept_keys.clear();
        self.super_tap = None;
        self.reveal = None;
        self.aids_paused();
        self.eis_suspend();
    }

    /// Hands `process_input_event` what libinput queued without its file descriptor turning
    /// readable: the devices it opened on taking the seat or on a resume, those it closed on a
    /// pause, and the initial state of their switches, such as a closed lid. The backend reads
    /// libinput only when that descriptor is readable, so these waited for the next key, a
    /// hot-plug or a resume: in the laptop's console hour the log showed no input device for an
    /// hour, though every device was open (C1 task 9, T9-2). Reading libinput also takes what
    /// the devices have sent meanwhile, which goes the same way.
    fn take_queued_input(&mut self) -> std::io::Result<()> {
        let Backend::Drm(drm) = &self.backend else {
            return Ok(());
        };
        let mut libinput = drm.libinput.clone();
        libinput.dispatch()?;
        for event in &mut libinput {
            match &event {
                LibinputEvent::Device(DeviceEvent::Added(added)) => {
                    tracing::info!(device = added.device().sysname(), "input device added");
                }
                LibinputEvent::Device(DeviceEvent::Removed(removed)) => {
                    tracing::info!(device = removed.device().sysname(), "input device removed");
                }
                _ => {}
            }
            match backend_event(event) {
                Some(event) => {
                    self.track_devices(&event);
                    self.process_input_event(event)
                }
                // As `process_input_event` does for every event: a gesture or a tablet event
                // keeps the session awake although the handler does not act on it.
                None => self.activity(),
            }
        }
        Ok(())
    }

    /// The session resumes: the input devices and the GPU are taken back, the monitors scanned
    /// again, since they may have changed meanwhile, and every output drawn.
    fn resume(&mut self) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        tracing::info!("the session resumes");
        // A session with no input, or with a GPU it cannot use, is dead and shows nothing wrong:
        // the compositor ends with an error; under greetd the session ends and the greeter returns.
        if drm.libinput.resume().is_err() {
            self.fail("libinput could not take the input devices back".into());
            return;
        }
        // Not reset: the frames that follow find out whether another master left the
        // device in a state they cannot use, and reset it then (`draw`).
        let activated = drm
            .heads
            .lock()
            .activate(false)
            .map_err(|error| error.to_string());
        if let Err(error) = activated {
            self.fail(format!("the GPU could not be taken back: {error}"));
            return;
        }
        // Decision 36: the leases end now, before any output is drawn; the GPU was not touched
        // while the session was paused.
        self.resume_leases();
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        for head in drm.outputs.values_mut() {
            head.frames.session_resumed();
            // The switch was activity: the idle daemon decides again from it (output power
            // plan, D8).
            if !head.powered {
                head.powered = true;
                head.drm_output.reset_buffers();
            }
        }
        self.kept_keys.clear();
        self.super_tap = None;
        self.reveal = None;
        // A failure may have been the switch's: the monitors that failed are tried again.
        drm.failed.clear();
        let device_id = drm.node.dev_id();
        self.power_restored();
        self.scan(device_id);
        let crtcs: Vec<crtc::Handle> = match &self.backend {
            Backend::Drm(drm) => drm.outputs.keys().copied().collect(),
            _ => Vec::new(),
        };
        for crtc in crtcs {
            self.schedule(crtc, Duration::ZERO);
        }
        if let Err(error) = self.take_queued_input() {
            self.fail(format!("libinput could not be read: {error}"));
        }
    }

    /// Ends the loop; `main` then exits with `reason` as the error.
    pub(crate) fn fail(&mut self, reason: String) {
        tracing::error!("{reason}");
        self.fatal.get_or_insert(reason);
        self.loop_signal.stop();
    }

    /// A GPU went: the compositor draws on one only, so when it is that one nothing can be shown
    /// and the compositor ends with an error. Any other GPU is not used.
    fn gpu_removed(&mut self, device_id: u64) {
        let Backend::Drm(drm) = &self.backend else {
            return;
        };
        if device_id == drm.node.dev_id() {
            self.revoke_device_leases();
            self.fail("the GPU the compositor draws on was removed".into());
        } else {
            tracing::warn!(device_id, "a GPU was removed; only the primary one is used");
        }
    }

    /// The monitors of device `device_id`, when it is the GPU: those plugged in are added,
    /// those unplugged removed.
    fn scan(&mut self, device_id: u64) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        if device_id != drm.node.dev_id() {
            return;
        }
        let events = match drm.scanner.scan_connectors(drm.heads.device()) {
            Ok(events) => events,
            Err(error) => {
                tracing::warn!(%error, "the monitors could not be scanned");
                return;
            }
        };
        self.take_down_replaced();
        for event in events {
            match event {
                DrmScanEvent::Connected {
                    connector,
                    crtc: Some(crtc),
                } => self.connected(&connector, crtc),
                DrmScanEvent::Disconnected {
                    connector,
                    crtc: Some(crtc),
                } => {
                    self.unleasable(connector.handle());
                    self.disconnected(&connector, crtc)
                }
                DrmScanEvent::Disconnected {
                    connector,
                    crtc: None,
                } => self.unleasable(connector.handle()),
                // The modes changed while it stayed plugged in: a monitor that could not be set
                // up with the modes it first reported is set up now, and one whose preferred
                // mode is another is set up again in it.
                DrmScanEvent::Changed {
                    connector,
                    crtc: Some(crtc),
                } => self.changed(&connector, crtc),
                DrmScanEvent::Connected { crtc: None, .. }
                | DrmScanEvent::Changed { crtc: None, .. } => {}
            }
        }
        // A connector's `non-desktop` mark changes with no event of the scanner's.
        self.reconcile_leasable();
        self.retry_leases();
        self.confirm_lock();
        self.retry_dark_monitors();
        // The record of the new set, once the scan has set up every monitor (ADR-0159).
        self.restore_outputs();
    }

    /// Takes down every monitor, shown or disabled, whose connector now holds another one, for
    /// `retry_dark_monitors` to set that one up. A monitor swapped between two scans, as while
    /// the machine slept, was never seen unplugged, and the scanner compares only the modes.
    fn take_down_replaced(&mut self) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        let shown = drm.outputs.values().map(|head| &head.output);
        let outputs: Vec<Output> = shown
            .chain(&self.output_management.disabled)
            .cloned()
            .collect();
        let mut replaced = Vec::new();
        for (info, crtc) in drm.scanner.crtcs() {
            let handle = info.handle();
            let Some(output) = outputs
                .iter()
                .find(|output| connector_of(output) == Some(handle))
            else {
                continue;
            };
            if info.state() != connector::State::Connected {
                continue;
            }
            let name = output.name();
            let edid = edid_of(drm.heads.device(), handle, &name, &mut drm.edid_faults);
            let read = identity_of(edid.as_deref(), &name, handle, &mut drm.edid_faults);
            if is_another_monitor(output, read) {
                tracing::info!(output = name, "another monitor took the place of this one");
                replaced.push((info.clone(), crtc));
            }
        }
        if replaced.is_empty() {
            return;
        }
        for (info, crtc) in replaced {
            self.disconnected(&info, crtc);
        }
        // Two monitors that swapped connectors are the same set, whose record is applied again.
        self.output_management.store.set = None;
    }

    /// The monitors the scanner holds plugged in that no output shows: one that had no CRTC to
    /// drive it when it was plugged in and has one since, or one that could not be set up and
    /// whose modes or CRTC are not what failed (`connected` skips those).
    fn retry_dark_monitors(&mut self) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        let plugged = |info: &connector::Info| info.state() == connector::State::Connected;
        let connectors = drm.scanner.connectors();
        drm.failed
            .retain(|handle, _| connectors.get(handle).is_some_and(plugged));
        let dark: Vec<(connector::Info, crtc::Handle)> = drm
            .scanner
            .crtcs()
            .filter(|(info, crtc)| plugged(info) && !drm.outputs.contains_key(crtc))
            .map(|(info, crtc)| (info.clone(), crtc))
            .collect();
        for info in drm.scanner.connectors().values() {
            if plugged(info) && drm.scanner.crtc_for_connector(&info.handle()).is_none() {
                tracing::debug!(
                    connector = ?info.handle(),
                    "a monitor is plugged in with no CRTC left to drive it"
                );
            }
        }
        for (info, crtc) in dark {
            self.connected(&info, crtc);
        }
    }

    /// Turns off, once the monitors are set up at start, every CRTC, connector and plane that no
    /// output drives: the device is not reset (#2007), so what the greeter left lit would stay
    /// on screen. One blocking commit, and none when nothing is left, as on a laptop whose only
    /// panel the greeter lit.
    fn turn_off_leftovers(&mut self) -> Result<(), String> {
        let Backend::Drm(drm) = &self.backend else {
            return Ok(());
        };
        let device = drm.heads.device();
        // Legacy KMS was reset when the device was opened.
        if !device.is_atomic() {
            return Ok(());
        }
        let read = |error: std::io::Error| format!("the GPU's state could not be read: {error}");
        let resources = device.resource_handles().map_err(read)?;
        let mut lit = Vec::new();
        for &crtc in resources.crtcs() {
            if device.get_crtc(crtc).map_err(read)?.mode().is_some() {
                lit.push(crtc);
            }
        }
        let mut bound = Vec::new();
        for &handle in resources.connectors() {
            if let Some(crtc) = bound_crtc(device, handle).map_err(read)? {
                bound.push((handle, crtc));
            }
        }
        let mut attached = Vec::new();
        for plane in device.plane_handles().map_err(read)? {
            if let Some(crtc) = device.get_plane(plane).map_err(read)?.crtc() {
                attached.push((plane, crtc));
            }
        }
        let mut driven = HashMap::new();
        for &crtc in drm.outputs.keys() {
            let planes = output_planes(device, crtc, drm.nvidia)?;
            let used = planes
                .primary
                .iter()
                .chain(&planes.cursor)
                .chain(&planes.overlay);
            driven.insert(crtc, used.map(|info| info.handle).collect());
        }
        let left = leftover(&lit, &driven, &bound, &attached);
        if left == Leftover::default() {
            return Ok(());
        }
        tracing::info!(?left, "what no output drives is turned off");
        let mut request = AtomicModeReq::new();
        add_turn_off(device, &mut request, &left.crtcs, &CRTC_OFF)?;
        add_turn_off(device, &mut request, &left.connectors, &CONNECTOR_OFF)?;
        add_turn_off(device, &mut request, &left.planes, &PLANE_OFF)?;
        device
            .atomic_commit(AtomicCommitFlags::ALLOW_MODESET, request)
            .map_err(|error| format!("what no output drives could not be turned off: {error}"))
    }

    /// Resets the GPU's state, as every start did before #2007, and sets up again the monitors
    /// that could not be set up on the state it had. The outputs already driven light again with
    /// their next frame, which sets their mode.
    fn reset_and_set_up(&mut self) -> Result<(), Error> {
        if let Backend::Drm(drm) = &mut self.backend {
            drm.heads.device_mut().reset_state()?;
            drm.failed.clear();
        }
        self.retry_dark_monitors();
        Ok(())
    }

    /// The modes of the monitor on `connector`, driven by `crtc`, changed: set up when it has no
    /// output; else its output keeps the mode it shows while the monitor still offers it, and
    /// goes to the preferred mode when it does not (`kept_mode`), keeping its place. The new
    /// mode is tried first, and when the GPU refuses it the output keeps the mode it has.
    fn changed(&mut self, connector: &connector::Info, crtc: crtc::Handle) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        let Some(head) = drm.outputs.get_mut(&crtc) else {
            return self.connected(connector, crtc);
        };
        let Some(preferred) = preferred_mode(connector) else {
            return;
        };
        let offered: Vec<Mode> = connector
            .modes()
            .iter()
            .map(|&mode| Mode::from(mode))
            .collect();
        let wl_mode = kept_mode(&offered, head.output.current_mode(), Mode::from(preferred));
        let Some(wanted) = drm_mode(connector, wl_mode) else {
            return;
        };
        head.output.set_preferred(Mode::from(preferred));
        if head.output.current_mode() == Some(wl_mode) {
            let output = head.output.clone();
            offer_modes(&output, connector);
            self.output_heads_changed();
            return;
        }
        let used = match gles(&mut drm.gpus, &drm.render_node) {
            Ok(renderer) => head
                .drm_output
                .use_mode::<_, Element>(wanted, renderer, &DrmOutputRenderElements::default())
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = used {
            tracing::warn!(%error, output = head.output.name(), "the new mode was refused: the output keeps its own");
            // Smithay may have committed a frame of its own on every output before giving up,
            // and forgotten the frames in flight: a lock needs new ones to be confirmed.
            self.request_redraw();
            return;
        }
        // A refused test makes Smithay commit a frame with the new mode, which lights the CRTC
        // of an output the power client turned off.
        if !head.powered {
            if let Err(error) = head
                .drm_output
                .with_compositor(|compositor| compositor.clear())
            {
                tracing::warn!(%error, output = head.output.name(), "the output could not be kept off");
            }
        }
        let output = head.output.clone();
        tracing::info!(
            output = output.name(),
            size = ?wl_mode.size,
            refresh_mhz = wl_mode.refresh,
            "a monitor changed mode"
        );
        output.change_current_state(Some(wl_mode), None, None, None);
        offer_modes(&output, connector);
        layer_map_for_output(&output).arrange();
        self.fit_to_outputs();
        self.request_redraw();
    }

    /// The outputs side by side again, in the order they were, after one changed size.
    pub(crate) fn arrange_outputs(&mut self) {
        let mut outputs: Vec<(i32, Output)> = self
            .space
            .outputs()
            .map(|output| {
                let x = self
                    .space
                    .output_geometry(output)
                    .map_or(0, |area| area.loc.x);
                (x, output.clone())
            })
            .collect();
        outputs.sort_by_key(|(x, _)| *x);
        let mut x = 0;
        for (_, output) in outputs {
            self.place_output(&output, (x, 0).into());
            x += self
                .space
                .output_geometry(&output)
                .map_or(0, |area| area.size.w);
        }
        self.fit_to_outputs();
    }

    /// A monitor plugged in on `connector`, driven by `crtc`: an output in its preferred mode,
    /// to the right of the others. One that could not be set up is remembered with the modes and
    /// the CRTC it failed with, and is tried again only when either changes.
    fn connected(&mut self, connector: &connector::Info, crtc: crtc::Handle) {
        // Decision 36: a display marked `non-desktop` is offered for lease, never an output.
        if self.leasable(connector, crtc) {
            return;
        }
        // A monitor a configuration disabled stays dark until one enables it, offering the modes
        // it has now.
        let mut disabled = self.output_management.disabled.iter();
        let shown = disabled.find(|output| connector_of(output) == Some(connector.handle()));
        if let Some(output) = shown.cloned() {
            offer_modes(&output, connector);
            self.output_heads_changed();
            return;
        }
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        if drm.outputs.contains_key(&crtc) {
            return;
        }
        let failed_with = (connector.clone(), crtc);
        if drm.failed.get(&connector.handle()).map(|(tried, _)| tried) == Some(&failed_with) {
            tracing::debug!(connector = ?connector.handle(), "a monitor that failed is not tried again as it was");
            return;
        }
        let name = format!(
            "{}-{}",
            connector.interface().as_str(),
            connector.interface_id()
        );
        match self.set_up(connector, crtc, &name) {
            Ok(()) => {
                if let Backend::Drm(drm) = &mut self.backend {
                    drm.failed.remove(&connector.handle());
                }
            }
            Err(NotSetUp { error, refused }) => {
                // Tried again when its modes or its CRTC change (`retry_dark_monitors`); at start,
                // the compositor ends if no monitor could be set up (`start`).
                tracing::error!(%error, output = name, "a monitor could not be set up");
                if let Backend::Drm(drm) = &mut self.backend {
                    drm.failed
                        .insert(connector.handle(), (failed_with, refused));
                }
            }
        }
    }

    /// The output of `connector` on `crtc`, in the preferred mode. Its global is created only
    /// once the GPU has accepted the mode, so a monitor that cannot be set up is never seen by a
    /// client.
    fn set_up(
        &mut self,
        connector: &connector::Info,
        crtc: crtc::Handle,
        name: &str,
    ) -> Result<(), NotSetUp> {
        let Backend::Drm(drm) = &mut self.backend else {
            return Ok(());
        };
        let mode = preferred_mode(connector).ok_or("the monitor has no mode")?;
        let wl_mode = Mode::from(mode);
        let output = connector_output(
            drm.heads.device(),
            connector.handle(),
            name,
            &mut drm.edid_faults,
            wl_mode,
        );
        output
            .user_data()
            .insert_if_missing(|| DrmConnector(connector.handle()));
        offer_modes(&output, connector);
        let kept_lit = lit_in(drm.heads.device(), connector.handle(), crtc, &mode);
        self.drive(connector, crtc, &output, mode)?;
        crate::state::publish_output(&self.display_handle, &output);
        tracing::info!(
            output = name,
            size = ?wl_mode.size,
            refresh_mhz = wl_mode.refresh,
            kept_lit = %kept_lit.map_or("unknown", |lit| if lit { "true" } else { "false" }),
            "a monitor was plugged in"
        );
        self.map_output(&output);
        Ok(())
    }

    /// Drives `output` on `crtc` in `mode`, for the monitor of `connector`, and draws it.
    fn drive(
        &mut self,
        connector: &connector::Info,
        crtc: crtc::Handle,
        output: &Output,
        mode: smithay::reexports::drm::control::Mode,
    ) -> Result<(), NotSetUp> {
        let Backend::Drm(drm) = &mut self.backend else {
            return Err("not the DRM backend".into());
        };
        let planes = output_planes(drm.heads.device(), crtc, drm.nvidia)?;
        let renderer = gles(&mut drm.gpus, &drm.render_node).map_err(|error| error.to_string())?;
        let drm_output = drm
            .heads
            .lock()
            .initialize_output::<_, Element>(
                crtc,
                mode,
                &[connector.handle()],
                output,
                Some(planes),
                renderer,
                &DrmOutputRenderElements::default(),
            )
            .map_err(|error| NotSetUp {
                refused: reset_may_fix(&error),
                error: error.to_string(),
            })?;
        let support =
            drm_output.with_compositor(|compositor| compositor.vrr_supported(connector.handle()));
        set_can_sync(
            output,
            support.is_ok_and(|support| support != VrrSupport::NotSupported),
        );
        drm.outputs.insert(
            crtc,
            Head {
                output: output.clone(),
                drm_output,
                frames: Frames::default(),
                failing: FailureLog::default(),
                timer: None,
                wanted: true,
                not_before: None,
                powered: true,
                tears: false,
            },
        );
        // An output the power client turned off stays off when a refused configuration drives
        // it again; one it never saw, a new monitor or one enabled again, is on (output power
        // plan, D8).
        if self.output_power.is_on(output) || !self.turn_off(crtc) {
            self.schedule(crtc, Duration::ZERO);
        }
        Ok(())
    }

    /// Stops driving `output`: its CRTC is cleared as its `DrmOutput` goes, and nothing more is
    /// drawn on it.
    fn undrive(&mut self, output: &Output) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        let driven = drm.outputs.iter().find(|(_, head)| head.output == *output);
        let Some(crtc) = driven.map(|(&crtc, _)| crtc) else {
            return;
        };
        if let Some((timer, _)) = drm.outputs.remove(&crtc).and_then(|head| head.timer) {
            self.loop_handle.remove(timer);
        }
    }

    /// Takes a step of an output configuration on the monitor `step` names; the GPU's refusal
    /// is the error.
    pub(crate) fn drm_step(&mut self, step: &Step) -> Result<(), String> {
        let output = step.output();
        let handle = connector_of(output).ok_or("the output shows no monitor")?;
        let Backend::Drm(drm) = &mut self.backend else {
            return Err("not the DRM backend".into());
        };
        let connector = drm
            .scanner
            .connectors()
            .get(&handle)
            .cloned()
            .ok_or("the monitor is gone")?;
        let offered = |wanted: Mode| {
            drm_mode(&connector, wanted).ok_or("the monitor does not offer the mode")
        };
        match step {
            Step::Disable { .. } => {
                self.undrive(output);
                Ok(())
            }
            Step::Enable { mode, sync, .. } => {
                let crtc = drm
                    .scanner
                    .crtc_for_connector(&handle)
                    .ok_or("no CRTC is left to drive the monitor")?;
                self.drive(&connector, crtc, output, offered(*mode)?)
                    .map_err(|failure| failure.error)?;
                if *sync {
                    if let Err(error) = self.use_adaptive_sync(output, handle, true) {
                        self.undrive(output);
                        return Err(error);
                    }
                }
                Ok(())
            }
            Step::Mode { to, .. } => {
                let mode = offered(*to)?;
                let head = drm
                    .outputs
                    .values_mut()
                    .find(|head| head.output == *output)
                    .ok_or("the output is not driven")?;
                let renderer =
                    gles(&mut drm.gpus, &drm.render_node).map_err(|error| error.to_string())?;
                head.drm_output
                    .use_mode::<_, Element>(mode, renderer, &DrmOutputRenderElements::default())
                    .map_err(|error| error.to_string())?;
                // As in `changed`: the test commit lights the CRTC of an output turned off.
                if !head.powered {
                    if let Err(error) = head
                        .drm_output
                        .with_compositor(|compositor| compositor.clear())
                    {
                        tracing::warn!(%error, output = output.name(), "the output could not be kept off");
                    }
                }
                Ok(())
            }
            Step::AdaptiveSync { on, .. } => self.use_adaptive_sync(output, handle, *on),
        }
    }

    /// Turns adaptive sync on or off on the monitor of `connector`, which `output` shows.
    fn use_adaptive_sync(
        &mut self,
        output: &Output,
        connector: connector::Handle,
        on: bool,
    ) -> Result<(), String> {
        let Backend::Drm(drm) = &mut self.backend else {
            return Err("not the DRM backend".into());
        };
        let head = drm
            .outputs
            .values_mut()
            .find(|head| head.output == *output)
            .ok_or("the output is not driven")?;
        head.drm_output.with_compositor(|compositor| {
            let support = compositor
                .vrr_supported(connector)
                .map_err(|error| error.to_string())?;
            if on && support == VrrSupport::NotSupported {
                return Err("the monitor has no adaptive sync".to_string());
            }
            compositor.use_vrr(on).map_err(|error| error.to_string())
        })
    }

    /// The monitor driven by `crtc` unplugged: its output goes, with its global and its layer
    /// surfaces, and the windows only it showed move onto the first output left.
    fn disconnected(&mut self, connector: &connector::Info, crtc: crtc::Handle) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        // Bandwidth or a CRTC may be free now: the monitors that failed are tried again.
        drm.failed.clear();
        // Another monitor on this connector is warned of afresh.
        drm.edid_faults
            .retain(|(handle, _)| *handle != connector.handle());
        let Some(head) = drm.outputs.remove(&crtc) else {
            // A monitor a configuration disabled is a head no more.
            let disabled = &mut self.output_management.disabled;
            let before = disabled.len();
            disabled.retain(|output| connector_of(output) != Some(connector.handle()));
            if disabled.len() != before {
                self.output_heads_changed();
            }
            return;
        };
        if let Some((timer, _)) = head.timer {
            self.loop_handle.remove(timer);
        }
        let output = head.output.clone();
        drop(head);
        if let Ok(renderer) = gles(&mut drm.gpus, &drm.render_node) {
            // The other outputs may now use the modifiers the gone one's bandwidth ruled out.
            if let Err(error) = drm.heads.lock().try_to_restore_modifiers::<_, Element>(
                renderer,
                &DrmOutputRenderElements::default(),
            ) {
                tracing::warn!(%error, "the other outputs keep their modifiers");
            }
        }
        tracing::info!(
            output = output.name(),
            connector = ?connector.handle(),
            "a monitor was unplugged"
        );
        self.remove_output(&output);
        crate::state::withdraw_output(self, &output);
        // The monitor that was the only one not yet showing the lock, or the last one, is gone.
        self.confirm_lock();
        self.request_redraw();
    }

    /// Draws the output of `crtc` after `delay`, in place of a draw scheduled before.
    fn schedule(&mut self, crtc: crtc::Handle, delay: Duration) {
        self.wake(crtc, delay, Wake::Draw);
    }

    /// Schedules the next draw of `crtc` after `delay`, in place of the one scheduled.
    fn wake(&mut self, crtc: crtc::Handle, delay: Duration, wake: Wake) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        let Some(head) = drm.outputs.get_mut(&crtc) else {
            return;
        };
        if let Some((timer, _)) = head.timer.take() {
            self.loop_handle.remove(timer);
        }
        let timer = Timer::from_duration(delay);
        match self.loop_handle.insert_source(timer, move |_, _, state| {
            if let Backend::Drm(drm) = &mut state.backend {
                if let Some(head) = drm.outputs.get_mut(&crtc) {
                    head.timer = None;
                }
            }
            state.draw(crtc);
            TimeoutAction::Drop
        }) {
            Ok(timer) => head.timer = Some((timer, wake)),
            Err(error) => {
                tracing::warn!(error = %error.error, "the next frame could not be scheduled")
            }
        }
    }

    /// The frame queued on `crtc` is on screen: its presentation feedback is sent and, when
    /// something changed meanwhile, the next frame is drawn after six tenths of a period, which
    /// leaves the clients most of the period to draw theirs, as anvil does.
    fn vblank(&mut self, crtc: crtc::Handle, metadata: Option<&DrmEventMetadata>) {
        let now = self.clock.now();
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        let Some(head) = drm.outputs.get_mut(&crtc) else {
            return;
        };
        if !head.frames.vblank() {
            return;
        }
        let Some(mode) = head.output.current_mode() else {
            return;
        };
        let period = Duration::from_secs_f64(1_000.0 / f64::from(mode.refresh.max(1)));
        let hardware = metadata.and_then(|metadata| match metadata.time {
            DrmEventTime::Monotonic(time) if !time.is_zero() => Some((time, metadata.sequence)),
            _ => None,
        });
        let (presented, sequence, flags) = match hardware {
            Some((time, sequence)) => (
                time.into(),
                sequence,
                wp_presentation_feedback::Kind::Vsync
                    | wp_presentation_feedback::Kind::HwClock
                    | wp_presentation_feedback::Kind::HwCompletion,
            ),
            None => (now, 0, wp_presentation_feedback::Kind::Vsync),
        };
        match head.drm_output.frame_submitted() {
            Ok(feedback) => {
                head.frames.presented(feedback.is_some());
                if let Some(mut feedback) = feedback {
                    feedback.presented(
                        presented,
                        Refresh::fixed(period),
                        u64::from(sequence),
                        flags,
                    );
                }
            }
            Err(error) => {
                // The whole frame is drawn and queued again, so that a lock frame reaches the
                // screen.
                tracing::warn!(%error, "a frame was not presented");
                head.drm_output.reset_buffers();
                head.wanted = true;
            }
        }
        head.not_before = Some(Instant::now() + period.mul_f64(0.6));
        let next = next_draw(head, Instant::now());
        let idle = next.is_none() && head.timer.is_none();
        self.confirm_lock();
        if let Some(delay) = next {
            self.schedule(crtc, delay);
        } else if idle && self.frame_callbacks_waiting() {
            // Only a draw sends a frame callback, and a request may have taken the throttle's
            // place: with no draw to follow, a surface still waiting is drawn for at the throttle.
            self.wake(crtc, FRAME_THROTTLE, Wake::Throttle);
        }
        // `locked` and the presentation feedback are sent here: flushed now, they leave with this
        // frame rather than at the end of the event loop's iteration.
        self.flush();
    }

    fn flush(&mut self) {
        if let Err(error) = self.display_handle.flush_clients() {
            tracing::warn!(%error, "the clients could not be flushed");
        }
    }

    /// A lock was taken. A frame of before, queued or on screen, drew another lock or none, so
    /// no output shows this one yet; with no output at all, there is nothing to wait for.
    pub fn lock_taken(&mut self) {
        if let Backend::Drm(drm) = &mut self.backend {
            for head in drm.outputs.values_mut() {
                head.frames.lock = LockFrames::default();
            }
            self.confirm_lock();
        }
    }

    /// Turns `output` on or off at the power client's request, and says whether it is on
    /// afterwards (output power plan, D5 and D6). Off, its CRTC is disabled and nothing is
    /// drawn; on, its next frame is drawn whole, and queuing it enables the CRTC again.
    /// Nested or headless, the mode is only recorded.
    pub fn power_output(&mut self, output: &Output, on: bool) -> bool {
        let Backend::Drm(drm) = &mut self.backend else {
            return on;
        };
        let Some((&crtc, head)) = drm
            .outputs
            .iter_mut()
            .find(|(_, head)| &head.output == output)
        else {
            return on;
        };
        if on {
            head.powered = true;
            head.drm_output.reset_buffers();
            head.wanted = true;
            self.schedule(crtc, Duration::ZERO);
            return true;
        }
        if !self.turn_off(crtc) {
            return true;
        }
        tracing::info!(output = output.name(), "the output is off");
        // The lock may have waited only for this output.
        self.confirm_lock();
        false
    }

    /// Turns the head of `crtc` off: its CRTC disabled, its timer gone and nothing drawn, its
    /// surfaces' frame callbacks sent at the throttle. False when the GPU refused, and the
    /// head stays on.
    fn turn_off(&mut self, crtc: crtc::Handle) -> bool {
        let Backend::Drm(drm) = &mut self.backend else {
            return false;
        };
        let Some(head) = drm.outputs.get_mut(&crtc) else {
            return false;
        };
        if let Err(error) = head
            .drm_output
            .with_compositor(|compositor| compositor.clear())
        {
            let output = head.output.name();
            tracing::warn!(%error, output, "the output could not be turned off");
            return false;
        }
        head.powered = false;
        head.frames.powered_off();
        if let Some((timer, _)) = head.timer.take() {
            self.loop_handle.remove(timer);
        }
        if self.frame_callbacks_waiting() {
            self.wake(crtc, FRAME_THROTTLE, Wake::Throttle);
        }
        true
    }

    /// A lock is confirmed only once every output presented a frame drawn locked. The other
    /// backends confirm from their frames alone: they draw every output each frame.
    pub(crate) fn confirm_lock(&mut self) {
        if let Backend::Drm(drm) = &self.backend {
            if lock_shown(
                drm.outputs
                    .values()
                    .map(|head| (head.powered, &head.frames.lock)),
            ) {
                self.locked_drawn();
            }
        }
    }

    /// Draws the output of `crtc` and queues the frame, unless one is queued already. With
    /// nothing new to show, nothing is queued and the output waits for the next request; while a
    /// surface still waits for a frame callback another frame's throttle sends, it draws again
    /// after that throttle.
    fn draw(&mut self, crtc: crtc::Handle) {
        let status = self.shown_cursor();
        let marks = self.marks();
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        let Some(head) = drm.outputs.get_mut(&crtc) else {
            return;
        };
        if head.frames.queued {
            return;
        }
        head.wanted = false;
        let output = head.output.clone();
        if !head.powered {
            // No element is on it, so its surfaces lose it as their primary output and get
            // their frame callbacks at the throttle, as a surface shown on no output does.
            let now = self.clock.now();
            self.frame_done(
                &output,
                &RenderElementStates::default(),
                false,
                now,
                FRAME_THROTTLE,
            );
            if self.frame_callbacks_waiting() {
                self.wake(crtc, FRAME_THROTTLE, Wake::Throttle);
            }
            self.flush();
            return;
        }
        let Some(mode) = output.current_mode() else {
            return;
        };
        let period = Duration::from_secs_f64(1_000.0 / f64::from(mode.refresh.max(1)));
        let frame_target = self.clock.now() + period;
        let started = Instant::now();
        let pointer = self
            .seat
            .get_pointer()
            .map(|pointer| (pointer.current_location(), status));
        let popups = self.composing.popups_on(&self.space, &output);
        let area = self.space.output_geometry(&output);
        let look = self
            .a11y
            .look(&output, area, pointer.as_ref().map(|(at, _)| *at));
        let drawn = match gles(&mut drm.gpus, &drm.render_node) {
            Ok(renderer) => render(
                renderer,
                head,
                &self.space,
                self.lock.as_ref(),
                &popups,
                &marks,
                pointer.as_ref(),
                &mut self.cursor,
                look,
            ),
            Err(error) => {
                tracing::error!(%error, "no renderer: the output draws again in a second");
                self.schedule(crtc, Duration::from_secs(1));
                return;
            }
        };
        let (rendered, states, sync) = match drawn {
            Ok(drawn) => drawn,
            Err(error) => {
                self.draw_failed(crtc, error, period);
                return;
            }
        };
        if let Some(stats) = &mut self.frame_stats {
            stats.drew(started.elapsed());
        }
        if let (true, Some(sync)) = (rendered, sync) {
            self.time_frame(&output, started, sync);
        }
        self.frame_done(&output, &states, false, frame_target, period);
        if rendered {
            let feedback = self.presentation_feedback(&output, &states);
            let locked = self.lock.is_some();
            if let Backend::Drm(drm) = &mut self.backend {
                if let Some(head) = drm.outputs.get_mut(&crtc) {
                    match head.drm_output.queue_frame(feedback) {
                        Ok(()) => {
                            head.frames.queued(locked);
                            head.failing.recovered(&head.output);
                        }
                        Err(error) => {
                            self.draw_failed(crtc, SwapBuffersError::from(error), period);
                            return;
                        }
                    }
                }
            }
        } else {
            let locked = self.lock.is_some();
            let waiting = self.frame_callbacks_waiting();
            let mut redraw = false;
            if let Backend::Drm(drm) = &mut self.backend {
                if let Some(head) = drm.outputs.get_mut(&crtc) {
                    if let Some(next) = after_nothing_new(head.not_before, period, Instant::now()) {
                        head.not_before = Some(next);
                    }
                    head.failing.recovered(&head.output);
                    // Nothing new does not confirm a lock: only a frame drawn locked that
                    // reached the screen does, so the whole frame is drawn again.
                    if locked && !head.frames.lock.shown {
                        head.drm_output.reset_buffers();
                        redraw = true;
                    }
                }
            }
            if redraw {
                self.schedule(crtc, period);
            } else if waiting {
                self.wake(crtc, FRAME_THROTTLE, Wake::Throttle);
            }
        }
        self.serve_captures();
        self.space.refresh();
        self.send_toplevel_states();
        self.send_dock_overlaps();
        self.refresh_materials();
        self.popups.cleanup();
        self.flush();
    }

    /// A frame that could not be drawn or queued. While the session is paused nothing is
    /// drawn until it resumes; a frame KMS refused after another master changed the device
    /// resets it; anything else is tried again a period later.
    fn draw_failed(&mut self, crtc: crtc::Handle, error: SwapBuffersError, period: Duration) {
        // The next frame is drawn whole, so that a lock frame lost here reaches the screen.
        if let Backend::Drm(drm) = &self.backend {
            if let Some(head) = drm.outputs.get(&crtc) {
                head.drm_output.reset_buffers();
            }
        }
        fn inactive(error: &(dyn std::error::Error + Send + Sync + 'static)) -> bool {
            match error.downcast_ref::<DrmError>() {
                Some(DrmError::DeviceInactive) => true,
                Some(DrmError::Access(DrmAccessError { source, .. })) => {
                    source.kind() == std::io::ErrorKind::PermissionDenied
                }
                _ => false,
            }
        }
        match &error {
            SwapBuffersError::TemporaryFailure(cause) if inactive(cause.as_ref()) => {
                tracing::debug!(%error, "no frame while the session is paused");
                return;
            }
            SwapBuffersError::ContextLost(cause)
                if matches!(
                    cause.downcast_ref::<DrmError>(),
                    Some(DrmError::TestFailed(_))
                ) =>
            {
                if let Backend::Drm(drm) = &mut self.backend {
                    if let Err(error) = drm.heads.device_mut().reset_state() {
                        tracing::warn!(%error, "the GPU's state could not be reset");
                    }
                }
            }
            _ => {}
        }
        // A failure that persists is retried every period: logged at the first, not at each.
        let first = match &mut self.backend {
            Backend::Drm(drm) => drm
                .outputs
                .get_mut(&crtc)
                .is_none_or(|head| head.failing.failed()),
            _ => true,
        };
        if first {
            tracing::warn!(%error, "a frame could not be drawn; tried again each refresh");
        } else {
            tracing::debug!(%error, "a frame could not be drawn");
        }
        self.schedule(crtc, period);
    }
}

/// Whether the draws of a head keep failing, for the log: the first failure is logged, the
/// repeats are not, and the recovery is.
#[derive(Clone, Copy, Debug, Default)]
struct FailureLog {
    failing: bool,
}

impl FailureLog {
    /// A draw failed; whether it is the first of a run, which is the one to log.
    fn failed(&mut self) -> bool {
        !std::mem::replace(&mut self.failing, true)
    }

    /// A draw worked; whether a run of failures ends, which is logged.
    fn worked(&mut self) -> bool {
        std::mem::replace(&mut self.failing, false)
    }

    fn recovered(&mut self, output: &Output) {
        if self.worked() {
            tracing::info!(output = output.name(), "frames are drawn again");
        }
    }
}

/// A monitor that could not be set up: why, and whether the GPU or KMS refused it
/// (`reset_may_fix`), which a reset of the state the greeter left may change (#2007).
struct NotSetUp {
    error: String,
    refused: bool,
}

impl From<String> for NotSetUp {
    fn from(error: String) -> Self {
        Self {
            error,
            refused: false,
        }
    }
}

impl From<&str> for NotSetUp {
    fn from(error: &str) -> Self {
        error.to_string().into()
    }
}

/// Whether a reset of the GPU's state may let a monitor that could not be set up be set up: KMS
/// refused its commit, an atomic test or an ioctl, which the CRTCs, connectors and planes the
/// greeter left may cause. A mode, a format or a plane the monitor or the GPU lacks, a CRTC
/// already driven, or a paused session stay as they are after a reset.
fn reset_may_fix<A, B, F, R>(error: &DrmOutputManagerError<A, B, F, R>) -> bool
where
    A: std::error::Error + Send + Sync + 'static,
    B: std::error::Error + Send + Sync + 'static,
    F: std::error::Error + Send + Sync + 'static,
    R: std::error::Error + Send + Sync + 'static,
{
    let drm = match error {
        DrmOutputManagerError::Drm(error)
        | DrmOutputManagerError::Frame(FrameError::DrmError(error))
        | DrmOutputManagerError::RenderFrame(RenderFrameError::PrepareFrame(
            FrameError::DrmError(error),
        )) => error,
        _ => return false,
    };
    match drm {
        DrmError::TestFailed(_) => true,
        DrmError::Access(DrmAccessError { source, .. }) => kernel_refused(source),
        _ => false,
    }
}

/// Whether an ioctl's error is a refusal of the kernel, not the lost master of a paused session
/// (`draw_failed`).
fn kernel_refused(source: &std::io::Error) -> bool {
    source.kind() != std::io::ErrorKind::PermissionDenied
}

/// The planes an output on `crtc` may use: all of the CRTC's, but the overlays on NVIDIA's
/// driver.
fn output_planes(device: &DrmDevice, crtc: crtc::Handle, nvidia: bool) -> Result<Planes, String> {
    let mut planes = device
        .planes(&crtc)
        .map_err(|error| format!("the planes of the CRTC could not be read: {error}"))?;
    if nvidia {
        planes.overlay.clear();
    }
    Ok(planes)
}

/// The timings of a mode, which the kernel compares to tell whether a commit sets a new mode:
/// the clock, the size, the horizontal and vertical sync and totals, the skew, the scan and the
/// flags; not the name or the type.
type Timing = (
    u32,
    (u16, u16),
    (u16, u16, u16),
    (u16, u16, u16),
    u16,
    u16,
    u32,
);

fn timing(mode: &smithay::reexports::drm::control::Mode) -> Timing {
    (
        mode.clock(),
        mode.size(),
        mode.hsync(),
        mode.vsync(),
        mode.hskew(),
        mode.vscan(),
        mode.flags().bits(),
    )
}

/// Whether the first commit of a monitor set up in `wanted` keeps its panel lit (#2007): its
/// CRTC is active, the monitor is bound to it, and it shows those timings. The kernel then sets
/// no mode, and an eDP panel is neither switched off nor waited on. In any other case the
/// commit sets the mode.
fn stays_lit(shown: Option<Timing>, active: bool, bound: bool, wanted: Timing) -> bool {
    active && bound && shown == Some(wanted)
}

/// `stays_lit` for the monitor of `connector` on `crtc` in `mode`, read before its first commit;
/// `None`, with a warning, when the CRTC or a property cannot be read. A legacy device was reset
/// when it was opened, so nothing on it is lit. The answer is only logged.
fn lit_in(
    device: &DrmDevice,
    connector: connector::Handle,
    crtc: crtc::Handle,
    mode: &smithay::reexports::drm::control::Mode,
) -> Option<bool> {
    if !device.is_atomic() {
        return Some(false);
    }
    let read = || -> std::io::Result<bool> {
        let shown = device.get_crtc(crtc)?.mode();
        let (_, active) = property_of(device, crtc, c"ACTIVE")?;
        let bound = bound_crtc(device, connector)? == Some(crtc);
        Ok(stays_lit(
            shown.as_ref().map(timing),
            active == 1,
            bound,
            timing(mode),
        ))
    };
    match read() {
        Ok(lit) => Some(lit),
        Err(error) => {
            tracing::warn!(%error, ?connector, "whether a monitor stays lit could not be read");
            None
        }
    }
}

/// The property `name` of the DRM object `object`: its handle and its raw value. A property
/// that cannot be described is skipped; when none is `name`, the last such error is the
/// failure, else `NotFound`.
fn property_of<T: ResourceHandle>(
    device: &impl ControlDevice,
    object: T,
    name: &std::ffi::CStr,
) -> std::io::Result<(property::Handle, u64)> {
    let set = device.get_properties(object)?;
    let (handles, values) = set.as_props_and_values();
    let mut unreadable = None;
    for (handle, raw) in handles.iter().zip(values) {
        match device.get_property(*handle) {
            Ok(info) if info.name() == name => return Ok((*handle, *raw)),
            Ok(_) => {}
            Err(error) => unreadable = Some(error),
        }
    }
    Err(unreadable.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("no property {name:?}"),
        )
    }))
}

/// The CRTC `connector` is bound to, `None` when unbound, read from its `CRTC_ID` property as
/// Smithay's atomic surface reads it, so a connector bound with no encoder counts. An atomic
/// property: a legacy device has none.
fn bound_crtc(
    device: &impl ControlDevice,
    connector: connector::Handle,
) -> std::io::Result<Option<crtc::Handle>> {
    let (_, raw) = property_of(device, connector, c"CRTC_ID")?;
    let raw = u32::try_from(raw).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "a CRTC_ID beyond an object id",
        )
    })?;
    Ok(from_u32(raw))
}

/// The properties, by name, that turn off a leftover (`State::turn_off_leftovers`), as Smithay's
/// reset does: a CRTC inactive with no mode, a connector on no CRTC, a plane on no CRTC with no
/// framebuffer.
type Off<const N: usize> = [(&'static std::ffi::CStr, property::Value<'static>); N];
const CRTC_OFF: Off<2> = [
    (c"ACTIVE", property::Value::Boolean(false)),
    (c"MODE_ID", property::Value::Unknown(0)),
];
const CONNECTOR_OFF: Off<1> = [(c"CRTC_ID", property::Value::CRTC(None))];
const PLANE_OFF: Off<2> = [
    (c"CRTC_ID", property::Value::CRTC(None)),
    (c"FB_ID", property::Value::Framebuffer(None)),
];

/// Adds to `request` the properties `off` of each of `objects`.
fn add_turn_off<T: ResourceHandle>(
    device: &impl ControlDevice,
    request: &mut AtomicModeReq,
    objects: &[T],
    off: &[(&'static std::ffi::CStr, property::Value<'static>)],
) -> Result<(), String> {
    for &object in objects {
        for &(name, value) in off {
            let (property, _) = property_of(device, object, name)
                .map_err(|error| format!("a property could not be found: {error}"))?;
            request.add_property(object, property, value);
        }
    }
    Ok(())
}

/// What the greeter may have left lit that no output drives (`State::turn_off_leftovers`).
#[derive(Debug, Default, PartialEq)]
struct Leftover {
    crtcs: Vec<crtc::Handle>,
    connectors: Vec<connector::Handle>,
    planes: Vec<plane::Handle>,
}

/// Of the CRTCs `lit` (those with a mode), the ones no output drives; the connectors `bound` to
/// one of them; and the planes `attached` to a CRTC that are not among those its output uses,
/// so every plane on a CRTC turned off, and on a driven one the planes its output leaves alone
/// (the overlays on NVIDIA's driver). The kernel refuses a CRTC turned off that still has a
/// connector or a plane.
fn leftover(
    lit: &[crtc::Handle],
    driven: &HashMap<crtc::Handle, HashSet<plane::Handle>>,
    bound: &[(connector::Handle, crtc::Handle)],
    attached: &[(plane::Handle, crtc::Handle)],
) -> Leftover {
    let crtcs: Vec<crtc::Handle> = lit
        .iter()
        .copied()
        .filter(|crtc| !driven.contains_key(crtc))
        .collect();
    let connectors = bound
        .iter()
        .filter(|(_, crtc)| crtcs.contains(crtc))
        .map(|&(handle, _)| handle)
        .collect();
    let planes = attached
        .iter()
        .filter(|(plane, crtc)| driven.get(crtc).is_none_or(|used| !used.contains(plane)))
        .map(|&(plane, _)| plane)
        .collect();
    Leftover {
        crtcs,
        connectors,
        planes,
    }
}

/// The mode a monitor is set up in: the one it prefers, else its first.
fn preferred_mode(connector: &connector::Info) -> Option<smithay::reexports::drm::control::Mode> {
    let modes = connector.modes();
    modes
        .iter()
        .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
        .or_else(|| modes.first())
        .copied()
}

/// What the frames and VBlanks of a head amount to, apart from the DRM calls: each VBlank is
/// matched here to the frame it presents, or to none.
#[derive(Clone, Copy, Debug, Default)]
struct Frames {
    /// A frame is queued and waits for its VBlank.
    queued: bool,
    /// The VBlanks still owed for frames queued before the output was turned off: each comes
    /// and presents nothing (`power_output`). A session switch drops them (`resume`).
    stale_vblanks: u8,
    /// Whether its frames showed the lock.
    lock: LockFrames,
}

impl Frames {
    /// A frame was queued, drawn `locked` or not.
    fn queued(&mut self, locked: bool) {
        self.queued = true;
        self.lock.queued(locked);
    }

    /// A VBlank came: whether it is the queued frame's. One owed to a frame `clear` dropped is
    /// not: the frame queued since the output came back on, if any, is not on screen yet, and a
    /// lock must not count it as shown.
    fn vblank(&mut self) -> bool {
        if self.stale_vblanks > 0 {
            self.stale_vblanks -= 1;
            return false;
        }
        self.queued = false;
        true
    }

    /// The queued frame's VBlank was handled; `submitted` is whether Smithay still held that
    /// frame. On a refused test `DrmOutput::use_mode` commits a frame of its own on every output,
    /// which asks for no event, and forgets the frame in flight, whose VBlank still comes: the
    /// screen then shows Smithay's frame, so the lock does not count this one.
    fn presented(&mut self, submitted: bool) {
        if submitted {
            self.lock.presented();
        }
    }

    /// The output was turned off and `clear` dropped the queued frame, if any.
    fn powered_off(&mut self) {
        if std::mem::take(&mut self.queued) {
            self.stale_vblanks = self.stale_vblanks.saturating_add(1);
        }
    }

    /// The session came back: no VBlank of before it left comes now.
    fn session_resumed(&mut self) {
        self.queued = false;
        self.stale_vblanks = 0;
    }
}

/// What the frames of a head showed of the lock. Only a frame on screen counts: a frame queued
/// and then not presented, or a draw with nothing new to show, changes nothing.
#[derive(Clone, Copy, Debug, Default)]
struct LockFrames {
    /// The queued frame was drawn locked.
    queued: bool,
    /// The frame on screen was drawn locked.
    shown: bool,
}

impl LockFrames {
    /// A frame was queued, drawn `locked` or not.
    fn queued(&mut self, locked: bool) {
        self.queued = locked;
        // An unlocked frame on its way: the screen may show the space before the lock is
        // asked for again, so what it showed before no longer confirms a lock.
        if !locked {
            self.shown = false;
        }
    }

    /// The queued frame reached the screen.
    fn presented(&mut self) {
        self.shown = self.queued;
    }
}

/// Whether every head of `heads`, each with whether it is on, shows the lock: a head that is
/// off shows nothing, so it hides the space as well as the lock does (output power plan, D7).
fn lock_shown<'a>(heads: impl IntoIterator<Item = (bool, &'a LockFrames)>) -> bool {
    heads
        .into_iter()
        .all(|(powered, frames)| !powered || frames.shown)
}

/// The delay of the next draw of `head`, when it must be scheduled at `now`: when something
/// may have changed and neither a queued frame (whose VBlank draws the next) nor a scheduled
/// draw will draw it. A wake-up at the throttle does not count: it would hold the request back
/// for up to a second.
fn next_draw(head: &Head, now: Instant) -> Option<Duration> {
    pacing(
        head.wanted,
        head.frames.queued,
        head.timer.map(|(_, wake)| wake),
        head.not_before,
        now,
    )
}

/// `next_draw`, of what it reads of the head: `wanted`, a frame queued, what the scheduled
/// draw is for, and the earliest next draw.
fn pacing(
    wanted: bool,
    queued: bool,
    scheduled: Option<Wake>,
    not_before: Option<Instant>,
    now: Instant,
) -> Option<Duration> {
    let busy = queued || scheduled == Some(Wake::Draw);
    (wanted && !busy).then(|| {
        not_before.map_or(Duration::ZERO, |not_before| {
            not_before.saturating_duration_since(now)
        })
    })
}

/// The earliest next draw after a draw at `now` that had nothing new to show: the first point of
/// the phase `not_before` holds, whole periods after it, at least half a period after `now`. A
/// chain of such draws keeps the phase the last VBlank set, six tenths of a period after it, as
/// anvil chains its frame target a period at a time; read from the clock after each draw, it
/// would slide later by each draw's time and its timer's lateness, until a frame drawn late in a
/// period missed its flip. Half a period keeps the output drawing at most once a refresh. With no
/// phase yet, a period after `now`; nothing when the instant cannot be counted.
fn after_nothing_new(
    not_before: Option<Instant>,
    period: Duration,
    now: Instant,
) -> Option<Instant> {
    let Some(phase) = not_before else {
        return now.checked_add(period);
    };
    let floor = now.checked_add(period.checked_div(2)?)?;
    if phase >= floor {
        return Some(phase);
    }
    let step = period.as_nanos().max(1);
    let behind = floor.duration_since(phase).as_nanos();
    let periods = behind
        .checked_add(step.saturating_sub(1))?
        .checked_div(step)?;
    let ahead = u64::try_from(periods.checked_mul(step)?).ok()?;
    phase.checked_add(Duration::from_nanos(ahead))
}

/// Draws the frame of `head`: the space, or the lock surface while `lock` holds the session,
/// with the pointer on top, the cursor its status names, when it is over the output, as `look`
/// says of the magnifier and the colour filters. Whether there was anything new to show, and
/// the elements' states.
#[allow(clippy::too_many_arguments)]
fn render(
    renderer: &mut GlesRenderer,
    head: &mut Head,
    space: &smithay::desktop::Space<Window>,
    lock: Option<&crate::lock::Lock>,
    popups: &[crate::input_method::PlacedPopup],
    marks: &Marks,
    pointer: Option<&(
        smithay::utils::Point<f64, smithay::utils::Logical>,
        smithay::input::pointer::CursorImageStatus,
    )>,
    cursor: &mut Cursor,
    look: Look,
) -> Result<(bool, RenderElementStates, Option<SyncPoint>), SwapBuffersError> {
    let output = &head.output;
    let scale = output.current_scale().fractional_scale();
    let mut elements: Vec<Element> = Vec::new();
    if let Some((location, status)) = pointer {
        let pointer: Vec<PointerElement<_>> =
            pointer_on(renderer, cursor, status, *location, space, output);
        elements.extend(pointer.into_iter().map(Element::Pointer));
    }
    match lock {
        Some(lock) => {
            if let Some(surface) = lock.surface_on(output) {
                elements.extend(
                    surface_elements::<_, SurfaceElement<_>>(
                        renderer,
                        surface,
                        (0, 0),
                        scale,
                        1.0,
                        Kind::Unspecified,
                    )
                    .into_iter()
                    .map(Element::Surface),
                );
            }
        }
        None => {
            for (surface, at) in popups {
                elements.extend(
                    surface_elements::<_, SurfaceElement<_>>(
                        renderer,
                        surface,
                        at.to_physical_precise_round(scale),
                        scale,
                        1.0,
                        Kind::Unspecified,
                    )
                    .into_iter()
                    .map(Element::Surface),
                );
            }
            let stacked = crate::marks::stack(renderer, space, output, marks);
            elements.extend(stacked.into_iter().map(Element::Space));
        }
    }
    // No region is blurred on the lock screen.
    let blurred = if lock.is_some() {
        None
    } else {
        Some(&*marks.blurred)
    };
    let elements = crate::background_effect::behind(output, blurred, elements);
    let zoomed = crate::look::zoomed(elements, look.zoom);
    // Read for each frame: a flip in flight when the lock or a layer above arrives completes,
    // and the next frame follows the new state.
    let tears = crate::tearing::tears(crate::tearing::conditions(
        space, output, lock, popups, marks, &zoomed,
    ));
    if tears != head.tears {
        head.tears = tears;
        // ponytail: every frame is a vsync flip; pass PresentationMode::Async to render_frame
        // here once Smithay's DRM backend has an asynchronous page flip (Smithay #1948).
        tracing::debug!(
            output = output.name(),
            tears,
            "decision 33's conditions for a torn flip changed; the frames stay vsync, as Smithay's DRM backend has no asynchronous page flip"
        );
    }
    let (frame, filtered) = match look.filter {
        Some(affine) => {
            let (element, states) = crate::look::filtered(renderer, output, &zoomed, affine)
                .map_err(|error| match error {
                    DamageError::Rendering(error) => SwapBuffersError::from(error),
                    DamageError::OutputNoMode(error) => {
                        SwapBuffersError::TemporaryFailure(Box::new(error))
                    }
                })?;
            (vec![Frame::Filtered(element)], Some(states))
        }
        None => (zoomed.into_iter().map(Frame::Zoomed).collect(), None),
    };
    let result = head
        .drm_output
        .render_frame(renderer, &frame, BACKGROUND, FrameFlags::DEFAULT)
        .map_err(|error| match error {
            RenderFrameError::PrepareFrame(error) => SwapBuffersError::from(error),
            RenderFrameError::RenderFrame(DamageError::Rendering(error)) => {
                SwapBuffersError::from(error)
            }
            RenderFrameError::RenderFrame(DamageError::OutputNoMode(error)) => {
                SwapBuffersError::TemporaryFailure(Box::new(error))
            }
        })?;
    // KMS waits for the frame through the plane's IN_FENCE_FD when the sync point can be
    // exported; when it cannot, the frame is waited for here, before its frame callbacks invite
    // the clients to reuse their buffers.
    if result.needs_sync() {
        if let PrimaryPlaneElement::Swapchain(element) = &result.primary_element {
            element
                .sync
                .wait()
                .map_err(|error| SwapBuffersError::TemporaryFailure(Box::new(error)))?;
        }
    }
    // The live check of VL13 times the frame to this sync point (`State::time_frame`).
    let sync = match &result.primary_element {
        PrimaryPlaneElement::Swapchain(element) => Some(element.sync.clone()),
        _ => None,
    };
    // Under the colour pass the frame is one element: the states are those of what it shows.
    Ok((!result.is_empty, filtered.unwrap_or(result.states), sync))
}

// Decision 36: the leases of the displays the kernel marks `non-desktop` (`drm_lease.rs`).

/// What a connector is by its `non-desktop` mark: a display offered for lease, a monitor of the
/// session, or, while the mark cannot be read, neither.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Role {
    Leased,
    Monitor,
    Unread,
}

impl Role {
    fn of(mark: &std::io::Result<bool>) -> Self {
        match mark {
            Ok(true) => Self::Leased,
            Ok(false) => Self::Monitor,
            Err(_) => Self::Unread,
        }
    }

    /// Whether the connector is offered for lease.
    fn offered(self) -> bool {
        self == Self::Leased
    }

    /// Whether the connector may be set up as an output of the session.
    fn output(self) -> bool {
        self == Self::Monitor
    }
}

/// Whether the kernel marks `connector` `non-desktop`, as a headset's. A property that cannot be
/// described is skipped; when none is the mark, the last such error is the failure.
fn non_desktop(device: &impl ControlDevice, connector: connector::Handle) -> std::io::Result<bool> {
    let set = device.get_properties(connector)?;
    let (handles, values) = set.as_props_and_values();
    let mut unreadable = None;
    for (handle, raw) in handles.iter().zip(values) {
        match device.get_property(*handle) {
            Ok(info) if info.name() == c"non-desktop" => {
                return Ok(info.value_type().convert_value(*raw).as_boolean() == Some(true));
            }
            Ok(_) => {}
            Err(error) => unreadable = Some(error),
        }
    }
    unreadable.map_or(Ok(false), Err)
}

/// How long after a switch of virtual terminal the compositor asked for a switch that paused
/// nothing is taken to be over: logind pauses the session well within it.
const SWITCH_SETTLES: Duration = Duration::from_secs(2);

/// The virtual terminal the kernel shows, from `tty0`. A switch to it pauses nothing, so
/// `switch_vt` does not start one. One that cannot be read is no virtual terminal.
fn shown_vt() -> Option<i32> {
    let active = std::fs::read_to_string("/sys/class/tty/tty0/active")
        .map_err(|error| tracing::warn!(%error, "the virtual terminal shown could not be read"))
        .ok()?;
    active.trim().strip_prefix("tty")?.parse().ok()
}

/// A connector offered for lease: the CRTC that drives it, and the name its clients are told.
struct Offer {
    crtc: crtc::Handle,
    name: String,
}

/// Ends a lease that was dropped: revokes it, confirms from the GPU's list of lessees that it
/// is gone, disables its CRTCs, so that the lessee's last frame does not stay on them, and
/// offers its connectors still marked `non-desktop` anew. Only the list counts: a lease its
/// client destroyed, or whose connector is gone, may still be listed, and a revocation that
/// failed because Smithay's drop had revoked it already is no failure once the list confirms
/// it. These are ioctls of the GPU's master; why one failed is the error. Nothing outside the
/// udev backend leases a GPU; the fixture's headless backend fails as it is told.
fn finish(backend: &mut Backend, ended: &Ended) -> Result<(), String> {
    let drm = match backend {
        Backend::Drm(drm) => drm,
        #[cfg(test)]
        Backend::Headless(headless) => return headless.lease_refused.clone().map_or(Ok(()), Err),
        #[allow(unreachable_patterns)]
        _ => return Ok(()),
    };
    let device = drm.heads.device();
    let lessee = std::num::NonZeroU32::new(ended.id).ok_or("the lease has no id")?;
    let revoked = device.revoke_lease(lessee);
    let lessees = device
        .list_lessees()
        .map_err(|error| format!("the lessees could not be listed: {error}"))?;
    if lessees.contains(&lessee) {
        return Err(match revoked {
            Err(error) => format!("the revocation failed: {error}"),
            Ok(()) => "the lessee is listed after its revocation".into(),
        });
    }
    for &crtc in &ended.crtcs {
        device
            .set_crtc(crtc, None, (0, 0), &[], None)
            .map_err(|error| format!("CRTC {crtc:?} could not be disabled: {error}"))?;
    }
    for &connector in &ended.connectors {
        drm.offer_again(connector);
    }
    Ok(())
}

impl Drm {
    /// Offers `connector` to the lease clients, while the session is active. Smithay's record
    /// of it is withdrawn first: that drops a lease of it Smithay still keeps, which would offer
    /// it a second time when its client destroys it, so each connector is offered once.
    fn offer_again(&mut self, connector: connector::Handle) {
        let (Some(leasing), Some(offer)) = (&mut self.leasing, self.leasable.get(&connector))
        else {
            return;
        };
        leasing.withdraw_connector(connector);
        if self.session.is_active() {
            leasing.add_connector::<State>(connector, offer.name.clone(), offer.name.clone());
        }
    }

    /// The session pauses: the lease clients are told that every connector went away.
    /// `suspend` is not used, since its `resume` offers a second time each connector that a
    /// lease destroyed in between offered again.
    fn withdraw_offers(&mut self) {
        if let Some(leasing) = &mut self.leasing {
            for &connector in self.leasable.keys() {
                leasing.withdraw_connector(connector);
            }
        }
    }

    /// The session resumes: every connector still offered is offered again.
    fn offer_all(&mut self) {
        let connectors: Vec<connector::Handle> = self.leasable.keys().copied().collect();
        for connector in connectors {
            self.offer_again(connector);
        }
    }
}

impl State {
    /// Offers the lease device of the GPU's primary node to the unconfined clients.
    fn offer_leases(&mut self, dh: &DisplayHandle) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        match crate::drm_lease::global(dh, &drm.node) {
            Ok(leasing) => drm.leasing = Some(leasing),
            Err(error) => tracing::warn!(%error, "no DRM lease device: no display is leased"),
        }
    }

    /// Whether `connector`, driven by `crtc`, is kept from being set up as an output: one marked
    /// `non-desktop` is offered for lease; one whose mark cannot be read is neither leased nor an
    /// output until a scan reads it.
    fn leasable(&mut self, connector: &connector::Info, crtc: crtc::Handle) -> bool {
        let Backend::Drm(drm) = &mut self.backend else {
            return false;
        };
        let handle = connector.handle();
        let mark = non_desktop(drm.heads.device(), handle);
        if let Err(error) = &mark {
            tracing::error!(%error, connector = ?handle, "whether a display is non-desktop could not be read: it is neither leased nor shown until a scan reads it");
        }
        let role = Role::of(&mark);
        if !role.offered() {
            return !role.output();
        }
        if let Entry::Vacant(entry) = drm.leasable.entry(handle) {
            let name = format!(
                "{}-{}",
                connector.interface().as_str(),
                connector.interface_id()
            );
            tracing::info!(
                connector = name,
                "a non-desktop display is offered for lease"
            );
            entry.insert(Offer { crtc, name });
            drm.offer_again(handle);
        }
        true
    }

    /// `connector` is offered for lease no more: it was unplugged or is no longer
    /// `non-desktop`. The lease that holds it is revoked and its CRTCs disabled; its other
    /// connectors, which Smithay forgot with the withdrawal, are offered anew (`finish`).
    fn unleasable(&mut self, connector: connector::Handle) {
        let Backend::Drm(drm) = &mut self.backend else {
            return;
        };
        if drm.leasable.remove(&connector).is_none() {
            return;
        }
        if let Some(leasing) = &mut drm.leasing {
            leasing.withdraw_connector(connector);
        }
        let device = drm.node.dev_id();
        self.leases
            .revoke_connector(device, connector, |ended| finish(&mut self.backend, ended));
        tracing::info!(?connector, "a display is offered for lease no more");
    }

    /// After a scan: a connector offered for lease that is unplugged or no longer `non-desktop`
    /// is withdrawn, and a monitor, shown or disabled, that became `non-desktop` is taken down,
    /// for `retry_dark_monitors` to offer it. A mark that cannot be read withdraws a lease, and
    /// `retry_dark_monitors` then sets up no output on it (`leasable`).
    fn reconcile_leasable(&mut self) {
        let Backend::Drm(drm) = &self.backend else {
            return;
        };
        let device = drm.heads.device();
        let connectors = drm.scanner.connectors();
        let plugged = |handle: &connector::Handle| {
            connectors
                .get(handle)
                .is_some_and(|info| info.state() == connector::State::Connected)
        };
        let withdrawn: Vec<connector::Handle> = drm
            .leasable
            .keys()
            .filter(|handle| {
                !plugged(handle) || !Role::of(&non_desktop(device, **handle)).offered()
            })
            .copied()
            .collect();
        let disabled = &self.output_management.disabled;
        let monitor = |info: &connector::Info, crtc: &crtc::Handle| {
            drm.outputs.contains_key(crtc)
                || disabled
                    .iter()
                    .any(|output| connector_of(output) == Some(info.handle()))
        };
        let became: Vec<(connector::Info, crtc::Handle)> = drm
            .scanner
            .crtcs()
            .filter(|(info, crtc)| {
                plugged(&info.handle())
                    && monitor(info, crtc)
                    && Role::of(&non_desktop(device, info.handle())).offered()
            })
            .map(|(info, crtc)| (info.clone(), crtc))
            .collect();
        for connector in withdrawn {
            self.unleasable(connector);
        }
        for (info, crtc) in became {
            tracing::info!(connector = ?info.handle(), "a monitor became a non-desktop display");
            self.disconnected(&info, crtc);
        }
    }

    /// The GPU is lost, about to be on a switch of virtual terminal, or back from a pause: its
    /// leases end.
    fn revoke_device_leases(&mut self) {
        let Backend::Drm(drm) = &self.backend else {
            return;
        };
        let device = drm.node.dev_id();
        self.leases
            .revoke_device(device, |ended| finish(&mut self.backend, ended));
    }

    /// The session pauses: the GPU is not touched until the resume, as libseat requires once the
    /// pause is acknowledged, and the lease clients are told that the connectors went away.
    pub(crate) fn pause_leases(&mut self) {
        self.leases.paused();
        if let Backend::Drm(drm) = &mut self.backend {
            drm.withdraw_offers();
        }
    }

    /// The session resumed, before any output is drawn: every lease ends, the ones left from
    /// before the pause included, and the connectors are offered again.
    pub(crate) fn resume_leases(&mut self) {
        self.leases.resumed();
        self.leases
            .revoke_all(|ended| finish(&mut self.backend, ended));
        if let Backend::Drm(drm) = &mut self.backend {
            drm.offer_all();
        }
    }

    /// Before a switch of virtual terminal the compositor makes from terminal `from`
    /// (decision 36): from here to the resume no lease is granted, and every lease ends while
    /// the compositor is still the GPU's master, which it is no longer when the pause is heard.
    /// The switch's number; `None` when a lease could not be ended, and then the terminal is
    /// not switched, for the lessee would go on scanning out on the seat another session holds.
    pub(crate) fn leases_before_switch(&mut self, from: Option<i32>) -> Option<u32> {
        let number = self.leases.switching(from);
        self.leases
            .revoke_all(|ended| finish(&mut self.backend, ended));
        if self.leases.proof().is_some() {
            return Some(number);
        }
        tracing::error!(connectors = ?self.leases.ending_connectors(), "a lease could not be ended before a switch of virtual terminal: the terminal is not switched");
        self.leases.switch_failed();
        None
    }

    /// A lock was requested: from now on no lease is granted, and every one ends.
    pub fn leases_locked(&mut self) {
        self.leases
            .lock_requested(|ended| finish(&mut self.backend, ended));
    }

    /// Tries again to end the leases that wait.
    pub fn retry_leases(&mut self) {
        self.leases.retry(|ended| finish(&mut self.backend, ended));
    }

    /// Whether a lease may be granted now. A backend without a session has no GPU to lease.
    pub(crate) fn may_lease(&self) -> bool {
        self.leases.may_grant()
            && match &self.backend {
                Backend::Drm(drm) => drm.session.is_active(),
                _ => true,
            }
    }

    /// A lease was granted; one granted while no grant may be made ends at once.
    pub(crate) fn lease_granted(&mut self, held: Held<Lease>) {
        self.leases
            .granted(held, |ended| finish(&mut self.backend, ended));
    }
}

impl DrmLeaseHandler for State {
    /// The lease device of the udev backend. The global exists only there, made with that
    /// state, which is never dropped or replaced, so every request of a lease client finds it.
    /// Elsewhere there is none, and Smithay releases the device or fails the request.
    fn drm_lease_state(&mut self, _node: DrmNode) -> Option<&mut DrmLeaseState> {
        match &mut self.backend {
            Backend::Drm(drm) => drm.leasing.as_mut(),
            _ => None,
        }
    }

    /// Leases the connectors asked for, each with its CRTC and a primary plane of that CRTC,
    /// while the session is active and no lock is requested. Smithay goes on after the
    /// `empty_lease` error it raises, so an empty request is refused here.
    fn lease_request(
        &mut self,
        node: DrmNode,
        request: DrmLeaseRequest,
    ) -> Result<DrmLeaseBuilder, LeaseRejected> {
        if !self.may_lease() || request.connectors.is_empty() {
            return Err(LeaseRejected::default());
        }
        let Backend::Drm(drm) = &self.backend else {
            return Err(LeaseRejected::default());
        };
        if node != drm.node {
            return Err(LeaseRejected::default());
        }
        let device = drm.heads.device();
        let mut builder = DrmLeaseBuilder::new(device);
        for connector in request.connectors {
            let crtc = drm
                .leasable
                .get(&connector)
                .ok_or_else(LeaseRejected::default)?
                .crtc;
            let planes = device.planes(&crtc).map_err(LeaseRejected::with_cause)?;
            let (plane, claim) = planes
                .primary
                .iter()
                .find_map(|info| {
                    device
                        .claim_plane(info.handle, crtc)
                        .map(|claim| (info.handle, claim))
                })
                .ok_or_else(LeaseRejected::default)?;
            builder.add_connector(connector);
            builder.add_crtc(crtc);
            builder.add_plane(plane, claim);
        }
        Ok(builder)
    }

    fn new_active_lease(&mut self, node: DrmNode, lease: DrmLease) {
        let held = Held {
            device: node.dev_id(),
            id: lease.id(),
            connectors: lease.connectors().copied().collect(),
            crtcs: lease.crtcs().copied().collect(),
            lease: Lease::Drm(Box::new(lease)),
        };
        tracing::info!(lease = held.id, connectors = ?held.connectors, "a non-desktop display is leased");
        self.lease_granted(held);
    }

    /// The client destroyed its lease: it ends as any other, from what the GPU lists.
    fn lease_destroyed(&mut self, _node: DrmNode, lease_id: u32) {
        tracing::info!(lease = lease_id, "a lease was destroyed by its client");
        self.leases
            .destroyed(lease_id, |ended| finish(&mut self.backend, ended));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{
        after_nothing_new, first_fault, identity_of, is_another_monitor, kept_mode, kernel_refused,
        leftover, lock_shown, output_of, pacing, render_path, reset_may_fix, stays_lit, EdidFault,
        FailureLog, Frames, Leftover, LockFrames, NotSetUp, Role, Timing, Wake, CONNECTOR_OFF,
        CRTC_OFF, PLANE_OFF,
    };
    use smithay::backend::drm::compositor::{FrameError, RenderFrameError};
    use smithay::backend::drm::output::DrmOutputManagerError;
    use smithay::backend::drm::DrmError;
    use smithay::reexports::drm::control::property::Value;
    use smithay::reexports::drm::control::{connector, crtc, from_u32, plane, RawResourceHandle};
    use std::collections::{HashMap, HashSet};
    use std::time::{Duration, Instant};

    /// A base block for "DEL", product 0xA0B3, serial 1, with a name descriptor and a correct
    /// checksum.
    pub(crate) fn dell() -> Vec<u8> {
        let mut b = vec![0u8; 128];
        b[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
        b[8..10].copy_from_slice(&((4u16 << 10) | (5 << 5) | 12).to_be_bytes());
        b[10..12].copy_from_slice(&0xA0B3u16.to_le_bytes());
        b[12] = 1;
        b[54 + 3] = 0xFC;
        b[54 + 5..54 + 5 + 10].copy_from_slice(b"U2412M\n   ");
        let sum = b.iter().fold(0u8, |s, x| s.wrapping_add(*x));
        b[127] = 0u8.wrapping_sub(sum);
        b
    }

    fn handle() -> smithay::reexports::drm::control::connector::Handle {
        smithay::reexports::drm::control::from_u32(7).expect("a nonzero id")
    }

    #[test]
    fn an_edid_fault_warns_once_per_connector_and_kind() {
        let mut seen = Default::default();
        let other = smithay::reexports::drm::control::from_u32(8).expect("a nonzero id");
        assert!(first_fault(&mut seen, handle(), EdidFault::Invalid));
        let again = first_fault(&mut seen, handle(), EdidFault::Invalid);
        assert!(!again, "a rescan");
        let kind = first_fault(&mut seen, handle(), EdidFault::Unreadable);
        assert!(kind, "another kind");
        let conn = first_fault(&mut seen, other, EdidFault::Invalid);
        assert!(conn, "another connector");
        // identity_of records the fault it meets.
        let id = identity_of(Some(&[0u8; 5]), "DP-1", other, &mut seen);
        assert!(id.is_none());
        assert!(!first_fault(&mut seen, other, EdidFault::Invalid));
    }

    #[test]
    fn an_output_reports_the_identity_in_its_edid() {
        let id = identity_of(Some(&dell()), "DP-1", handle(), &mut Default::default())
            .expect("an identity");
        assert_eq!(
            (id.make.as_str(), id.model.as_str(), id.serial.as_str()),
            ("DEL", "U2412M", "1")
        );
    }

    #[test]
    fn set_up_builds_the_output_from_the_identity_in_the_edid() {
        let mode = smithay::output::Mode {
            size: (1920, 1080).into(),
            refresh: 60_000,
        };
        let edid = dell();
        let output = output_of(Some(&edid), "DP-1", handle(), &mut Default::default(), mode);
        let physical = output.physical_properties();
        assert_eq!(
            (
                physical.make.as_str(),
                physical.model.as_str(),
                physical.serial_number.as_str()
            ),
            ("DEL", "U2412M", "1")
        );
        assert_eq!(output.current_mode(), Some(mode));
    }

    /// The placeholder, and no mark of an EDID read: the state file knows such a monitor by its
    /// connector (ADR-0159). A valid EDID marks the output.
    #[test]
    fn an_output_with_no_edid_or_a_bad_one_keeps_the_placeholder() {
        let mode = smithay::output::Mode {
            size: (1920, 1080).into(),
            refresh: 60_000,
        };
        let mut bad = dell();
        bad[127] = bad[127].wrapping_add(1);
        for edid in [None, Some(bad.as_slice()), Some(&[0u8; 7][..])] {
            let output = output_of(edid, "DP-1", handle(), &mut Default::default(), mode);
            let physical = output.physical_properties();
            assert_eq!(
                (
                    physical.make.as_str(),
                    physical.model.as_str(),
                    physical.serial_number.as_str()
                ),
                ("Athanor", "DRM", "")
            );
            assert_eq!(
                crate::output_state::Identity::of(&output),
                crate::output_state::Identity::Connector("DP-1".into())
            );
        }
        let output = output_of(
            Some(&dell()),
            "DP-1",
            handle(),
            &mut Default::default(),
            mode,
        );
        assert!(matches!(
            crate::output_state::Identity::of(&output),
            crate::output_state::Identity::Edid { .. }
        ));
    }

    /// Monitors of the same model and modes differ only in their serial, which the scanner does
    /// not compare. An EDID that is missing or bad on a rescan takes nothing down.
    #[test]
    fn a_monitor_swapped_on_its_connector_is_another_one() {
        let mode = smithay::output::Mode {
            size: (1920, 1080).into(),
            refresh: 60_000,
        };
        let read = |edid: &[u8]| identity_of(Some(edid), "DP-1", handle(), &mut Default::default());
        let shown =
            |edid: Option<&[u8]>| output_of(edid, "DP-1", handle(), &mut Default::default(), mode);
        let mut twin = dell();
        twin[12] = 2;
        twin[127] = twin[127].wrapping_sub(1);
        let output = shown(Some(&dell()));
        assert!(
            !is_another_monitor(&output, read(&dell())),
            "the same monitor"
        );
        assert!(is_another_monitor(&output, read(&twin)), "another serial");
        assert!(!is_another_monitor(&output, None), "no EDID this time");
        assert!(
            !is_another_monitor(&output, read(&[0; 128])),
            "a bad EDID this time"
        );
        let placeholder = shown(None);
        assert!(!is_another_monitor(&placeholder, None), "still no EDID");
        assert!(
            !is_another_monitor(&placeholder, read(&dell())),
            "its EDID came later"
        );
    }

    #[test]
    fn an_output_draws_only_when_asked_and_at_most_once_a_refresh() {
        let now = Instant::now();
        let period = Duration::from_millis(16);
        assert_eq!(pacing(false, false, None, None, now), None, "idle: no draw");
        assert_eq!(
            pacing(true, false, None, None, now),
            Some(Duration::ZERO),
            "asked: at once"
        );
        assert_eq!(
            pacing(true, true, None, None, now),
            None,
            "a queued frame draws it"
        );
        assert_eq!(
            pacing(true, false, Some(Wake::Draw), None, now),
            None,
            "a scheduled draw draws it"
        );
        assert_eq!(
            pacing(true, false, Some(Wake::Throttle), None, now),
            Some(Duration::ZERO),
            "a wake-up at the throttle does not hold a request back"
        );
        assert_eq!(
            pacing(false, false, Some(Wake::Throttle), None, now),
            None,
            "nor draws unasked"
        );
        assert_eq!(
            pacing(true, false, None, Some(now + period), now),
            Some(period),
            "not before a refresh after the last draw"
        );
        assert_eq!(
            pacing(true, false, None, Some(now), now + period),
            Some(Duration::ZERO),
            "at once when that refresh is over"
        );
    }

    /// After a draw with nothing new, the next draw keeps the phase the last VBlank set, however
    /// late the draws run: whole periods after it, at least half a period after the draw and at
    /// most a period and a half, so that the output still draws at most once a refresh.
    #[test]
    fn a_chain_of_empty_draws_keeps_its_phase() {
        // 59.934 Hz, as `vblank` and `draw` compute the period.
        let period = Duration::from_secs_f64(1_000.0 / f64::from(59_934));
        let first = Instant::now() + period.mul_f64(0.6);
        let on_phase = |next: Instant, drawn: Instant| {
            assert_eq!(
                (next - first).as_nanos() % period.as_nanos(),
                0,
                "whole periods after the VBlank's phase"
            );
            assert!(
                next >= drawn + period / 2,
                "at least half a period after the draw"
            );
            assert!(
                next <= drawn + period * 3 / 2,
                "at most a period and a half after it"
            );
        };
        let mut not_before = first;
        for _ in 0..20 {
            // The timer fires 2 ms late and the draw takes 1 ms.
            let drawn = not_before + Duration::from_millis(3);
            let next = after_nothing_new(Some(not_before), period, drawn).expect("a next draw");
            on_phase(next, drawn);
            not_before = next;
        }
        for late in [0.99, 2.3] {
            let drawn = first + period.mul_f64(late);
            let next = after_nothing_new(Some(first), period, drawn).expect("a next draw");
            on_phase(next, drawn);
        }
        let now = Instant::now();
        assert_eq!(
            after_nothing_new(None, period, now),
            Some(now + period),
            "with no phase yet, a period after the draw"
        );
    }

    /// The lock client is told `locked` only once every output presented a frame drawn locked:
    /// a frame whose submission failed, or a draw with nothing new, does not count.
    #[test]
    fn the_lock_is_confirmed_only_by_locked_frames_on_every_screen() {
        let (mut first, mut second) = (LockFrames::default(), LockFrames::default());
        assert!(
            !lock_shown([(true, &first), (true, &second)]),
            "unlocked frames on screen"
        );
        first.queued(true);
        second.queued(true);
        second.presented();
        // The first output's frame failed to present, then a draw had nothing new: neither
        // reaches it.
        assert!(
            !lock_shown([(true, &first), (true, &second)]),
            "the first screen is not locked yet"
        );
        first.queued(true);
        first.presented();
        assert!(
            lock_shown([(true, &first), (true, &second)]),
            "both screens show the lock"
        );
        second.queued(false);
        assert!(
            !lock_shown([(true, &first), (true, &second)]),
            "an unlocked frame on its way: a lock asked for now is not shown by the old frame"
        );
        second.queued(true);
        assert!(
            !lock_shown([(true, &first), (true, &second)]),
            "a locked frame only queued"
        );
        second.presented();
        assert!(
            lock_shown([(true, &first), (true, &second)]),
            "locked again on both"
        );
        // A lock taken forgets what an earlier one showed.
        first = LockFrames::default();
        assert!(!lock_shown([(true, &first), (true, &second)]));
    }

    /// An output that is off shows the lock: cosmic-idle locks after it blanks the outputs, and
    /// waits for `locked`.
    #[test]
    fn an_output_that_is_off_shows_the_lock() {
        let (off, mut on) = (LockFrames::default(), LockFrames::default());
        assert!(lock_shown([(false, &off), (false, &on)]), "both off");
        assert!(
            !lock_shown([(false, &off), (true, &on)]),
            "the other shows the space"
        );
        on.queued(true);
        on.presented();
        assert!(
            lock_shown([(false, &off), (true, &on)]),
            "the other shows the lock"
        );
    }

    /// A frame in flight when the output turns off: its VBlank presents nothing, and the frame
    /// queued once the output is back on waits for its own.
    #[test]
    fn a_power_off_with_a_frame_in_flight_owes_a_vblank_that_presents_nothing() {
        let mut frames = Frames::default();
        frames.queued(true);
        frames.powered_off();
        assert!(!frames.queued, "nothing waits while the output is off");
        frames.queued(true);
        assert!(!frames.vblank(), "the dropped frame's VBlank");
        assert!(frames.queued, "the new frame is still queued");
        assert!(!frames.lock.shown);
        assert!(frames.vblank(), "the new frame's VBlank");
        assert!(!frames.queued);
        frames.presented(true);
        assert!(frames.lock.shown);
    }

    /// Off with nothing in flight: no VBlank is owed, so the next one is the next frame's.
    #[test]
    fn a_power_off_with_nothing_in_flight_owes_nothing() {
        let mut frames = Frames::default();
        frames.powered_off();
        frames.queued(false);
        assert!(frames.vblank());
    }

    /// Two power-offs before an event is read: two VBlanks are owed, each to a dropped frame.
    #[test]
    fn two_power_offs_before_an_event_owe_two_vblanks() {
        let mut frames = Frames::default();
        frames.queued(false);
        frames.powered_off();
        frames.queued(false);
        frames.powered_off();
        frames.queued(true);
        assert!(!frames.vblank());
        assert!(!frames.vblank());
        assert!(frames.queued);
        assert!(frames.vblank());
    }

    /// A session switch drops what was in flight, so a new frame's VBlank is its own, and what
    /// the screen showed of the lock stands.
    #[test]
    fn a_session_switch_drops_the_owed_vblanks() {
        let mut frames = Frames::default();
        frames.queued(true);
        assert!(frames.vblank());
        frames.presented(true);
        frames.queued(true);
        frames.powered_off();
        frames.session_resumed();
        assert!(!frames.queued);
        assert!(frames.lock.shown);
        frames.queued(true);
        assert!(frames.vblank());
    }

    /// A mode change's fallback forgets the frame in flight and commits its own, which asks for
    /// no event. The VBlank of the frame in flight still comes and ends it, so the next draw
    /// goes on, but with nothing submitted the lock does not count it.
    #[test]
    fn a_frame_a_mode_change_forgot_is_not_counted_for_the_lock() {
        let mut frames = Frames::default();
        frames.queued(true);
        assert!(frames.vblank());
        assert!(!frames.queued, "the next draw is not held back");
        frames.presented(false);
        assert!(!frames.lock.shown);
        frames.queued(true);
        assert!(frames.vblank());
        frames.presented(true);
        assert!(frames.lock.shown);
    }

    /// With no output there is nothing to wait for: a lock is confirmed at once.
    #[test]
    fn a_lock_with_no_output_is_shown() {
        assert!(lock_shown([]));
    }

    /// A monitor whose modes change keeps the mode the user set while it still offers it, and
    /// goes to its preferred mode only when it does not.
    #[test]
    fn a_changed_monitor_keeps_the_mode_it_still_offers() {
        let mode = |width: i32| smithay::output::Mode {
            size: (width, 1080).into(),
            refresh: 60_000,
        };
        let offered = [mode(1920), mode(1280)];
        assert_eq!(
            kept_mode(&offered, Some(mode(1280)), mode(1920)),
            mode(1280)
        );
        assert_eq!(
            kept_mode(&offered, Some(mode(1024)), mode(1920)),
            mode(1920)
        );
        assert_eq!(kept_mode(&offered, None, mode(1920)), mode(1920));
    }

    /// A 1920x1080 mode at 60 Hz, and the same size at 48 Hz, which only the clock tells apart.
    const PANEL: Timing = (
        138_700,
        (1920, 1080),
        (1968, 2000, 2080),
        (1083, 1088, 1111),
        0,
        0,
        10,
    );
    const PANEL_48: Timing = (
        110_960,
        (1920, 1080),
        (1968, 2000, 2080),
        (1083, 1088, 1111),
        0,
        0,
        10,
    );

    /// A panel the greeter left lit in the mode the monitor is set up in stays lit; another
    /// mode, a CRTC turned off by the greeter's blanking, no mode, or a CRTC the monitor is not
    /// bound to has the first commit set the mode.
    #[test]
    fn a_panel_stays_lit_only_in_the_mode_it_shows() {
        assert!(
            stays_lit(Some(PANEL), true, true, PANEL),
            "lit in that mode"
        );
        assert!(
            !stays_lit(Some(PANEL_48), true, true, PANEL),
            "lit in another mode"
        );
        assert!(!stays_lit(Some(PANEL), false, true, PANEL), "blanked");
        assert!(!stays_lit(None, false, true, PANEL), "no mode");
        assert!(
            !stays_lit(Some(PANEL), true, false, PANEL),
            "bound to another CRTC"
        );
    }

    fn object<T: From<RawResourceHandle>>(raw: u32) -> T {
        from_u32(raw).expect("a handle is not zero")
    }

    /// The laptop: the greeter lit the panel on CRTC 1 with its primary plane, and the output
    /// drives it; nothing is left, and no commit is made.
    #[test]
    fn nothing_is_left_when_the_output_drives_what_the_greeter_lit() {
        let crtc: crtc::Handle = object(1);
        let (primary, cursor): (plane::Handle, plane::Handle) = (object(10), object(11));
        let driven = HashMap::from([(crtc, HashSet::from([primary, cursor]))]);
        let edp: connector::Handle = object(100);
        let left = leftover(&[crtc], &driven, &[(edp, crtc)], &[(primary, crtc)]);
        assert_eq!(left, Leftover::default());
    }

    /// A monitor the greeter lit on CRTC 2 that no output drives is turned off with its
    /// connector and its planes; the driven CRTC 1 keeps its own, and an overlay its output
    /// leaves alone, as on NVIDIA's driver, is turned off.
    #[test]
    fn what_no_output_drives_is_turned_off() {
        let (driven_crtc, dark_crtc): (crtc::Handle, crtc::Handle) = (object(1), object(2));
        let (primary, overlay, dark_primary, dark_cursor): (
            plane::Handle,
            plane::Handle,
            plane::Handle,
            plane::Handle,
        ) = (object(10), object(12), object(20), object(21));
        let driven = HashMap::from([(driven_crtc, HashSet::from([primary]))]);
        let (edp, hdmi): (connector::Handle, connector::Handle) = (object(100), object(101));
        let left = leftover(
            &[driven_crtc, dark_crtc],
            &driven,
            &[(edp, driven_crtc), (hdmi, dark_crtc)],
            &[
                (primary, driven_crtc),
                (overlay, driven_crtc),
                (dark_primary, dark_crtc),
                (dark_cursor, dark_crtc),
            ],
        );
        assert_eq!(
            left,
            Leftover {
                crtcs: vec![dark_crtc],
                connectors: vec![hdmi],
                planes: vec![overlay, dark_primary, dark_cursor],
            }
        );
    }

    /// A plane its output could use on a driven CRTC but attached to a lit CRTC no output
    /// drives is turned off with that CRTC: what it is attached to decides, not what could use
    /// it.
    #[test]
    fn a_plane_is_judged_by_the_crtc_it_is_attached_to() {
        let (driven_crtc, dark_crtc): (crtc::Handle, crtc::Handle) = (object(1), object(2));
        let shared: plane::Handle = object(10);
        let driven = HashMap::from([(driven_crtc, HashSet::from([shared]))]);
        let left = leftover(
            &[driven_crtc, dark_crtc],
            &driven,
            &[],
            &[(shared, dark_crtc)],
        );
        assert_eq!(
            left,
            Leftover {
                crtcs: vec![dark_crtc],
                connectors: vec![],
                planes: vec![shared],
            }
        );
    }

    /// A lit CRTC no output drives, with no connector and no plane left on it, is turned off
    /// alone.
    #[test]
    fn a_bare_lit_crtc_is_turned_off() {
        let crtc: crtc::Handle = object(3);
        let left = leftover(&[crtc], &HashMap::new(), &[], &[]);
        assert_eq!(
            left,
            Leftover {
                crtcs: vec![crtc],
                ..Leftover::default()
            }
        );
    }

    /// The commit that turns off a leftover sets a CRTC inactive with no mode, and takes a
    /// connector and a plane off any CRTC, a plane off any framebuffer too.
    #[test]
    fn a_leftover_is_turned_off_as_smithay_resets_it() {
        assert_eq!(
            CRTC_OFF,
            [
                (c"ACTIVE", Value::Boolean(false)),
                (c"MODE_ID", Value::Unknown(0))
            ]
        );
        assert_eq!(CONNECTOR_OFF, [(c"CRTC_ID", Value::CRTC(None))]);
        assert_eq!(
            PLANE_OFF,
            [
                (c"CRTC_ID", Value::CRTC(None)),
                (c"FB_ID", Value::Framebuffer(None))
            ]
        );
    }

    /// KMS's refusal of a monitor, an atomic test or a refused ioctl, has the state reset at
    /// start; a monitor with no mode, a format the plane lacks, a CRTC already driven or a paused
    /// session does not, so a monitor no reset helps leaves the lit panel alone (#2007).
    #[test]
    fn only_a_refusal_of_kms_resets_the_state() {
        type Failure =
            DrmOutputManagerError<std::io::Error, std::io::Error, std::io::Error, std::io::Error>;
        let crtc: crtc::Handle = object(1);
        let tested = || DrmError::TestFailed(crtc);
        assert!(reset_may_fix(&Failure::Drm(tested())), "an atomic test");
        assert!(reset_may_fix(&Failure::Frame(FrameError::DrmError(
            tested()
        ))));
        assert!(reset_may_fix(&Failure::RenderFrame(
            RenderFrameError::PrepareFrame(FrameError::DrmError(tested()))
        )));
        assert!(
            kernel_refused(&std::io::ErrorKind::InvalidInput.into()),
            "a refused commit"
        );
        assert!(
            !kernel_refused(&std::io::ErrorKind::PermissionDenied.into()),
            "a paused session"
        );
        assert!(!reset_may_fix(&Failure::Drm(DrmError::DeviceInactive)));
        assert!(!reset_may_fix(&Failure::DuplicateCrtc(crtc)));
        assert!(!reset_may_fix(&Failure::Frame(
            FrameError::NoSupportedPlaneFormat
        )));
        assert!(!NotSetUp::from("the monitor has no mode").refused);
    }

    /// A connector whose `non-desktop` mark cannot be read is neither offered for lease nor set
    /// up as an output; only a mark read `false` makes a monitor of the session.
    #[test]
    fn an_unread_mark_neither_leases_nor_shows_a_connector() {
        let unread = Role::of(&Err(std::io::Error::from_raw_os_error(5)));
        assert!(!unread.offered() && !unread.output(), "unread");
        let leased = Role::of(&Ok(true));
        assert!(leased.offered() && !leased.output(), "non-desktop");
        let monitor = Role::of(&Ok(false));
        assert!(!monitor.offered() && monitor.output(), "a monitor");
    }

    #[test]
    fn a_failure_that_persists_is_logged_once() {
        let mut log = FailureLog::default();
        assert!(!log.worked(), "nothing to recover from");
        assert!(log.failed(), "the first failure is logged");
        assert!(!log.failed(), "the repeats are not");
        assert!(!log.failed());
        assert!(log.worked(), "the recovery is logged");
        assert!(!log.worked());
        assert!(log.failed(), "a new run logs again");
    }

    #[test]
    fn only_a_device_without_a_render_node_in_sysfs_draws_on_its_primary_node() {
        use std::io::{Error, ErrorKind};
        use std::path::{Path, PathBuf};
        let sysfs = Path::new("/sys/dev/char/226:0/device/drm");
        let names = |names: &[&str]| Ok(names.iter().map(|name| name.to_string()).collect());
        let missing = || Err(Error::new(ErrorKind::NotFound, "not found"));
        let render = PathBuf::from("/dev/dri/renderD128");
        // A render node found is drawn on.
        let found = render_path(sysfs, names(&["card0", "renderD128"]), Ok(render.clone()));
        assert_eq!(found, Ok(Some(render)));
        // simpledrm: sysfs lists only the primary node (#1462).
        assert_eq!(render_path(sysfs, names(&["card0"]), missing()), Ok(None));
        // Listed in sysfs and missing from /dev/dri: an error naming both paths.
        let hidden = render_path(sysfs, names(&["card0", "renderD128"]), missing());
        let hidden = hidden.err().unwrap_or_default();
        assert!(
            hidden.contains("/sys/dev/char/226:0/device/drm"),
            "{hidden}"
        );
        assert!(hidden.contains("/dev/dri/renderD128"), "{hidden}");
        // A sysfs directory that cannot be read, and any other failure of the lookup.
        let unreadable = Err(Error::new(ErrorKind::PermissionDenied, "denied"));
        assert!(render_path(sysfs, unreadable, missing()).is_err());
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::Other,
            ErrorKind::Interrupted,
        ] {
            let failed = Err(Error::new(kind, "lookup"));
            assert!(
                render_path(sysfs, names(&["card0"]), failed).is_err(),
                "{kind:?}"
            );
        }
    }
}
