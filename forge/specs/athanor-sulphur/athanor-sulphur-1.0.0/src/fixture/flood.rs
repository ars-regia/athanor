//! A client that writes requests as fast as it can does not starve the others: the backend reads
//! each client's socket once per pass and returns to the event loop after one pass over the
//! clients that have something to read, or sooner when the pass's time is up
//! (vendor/wayland-backend/PATCHES.md, changes 4 and 6).

use super::null_arguments::{string, Wire, REGISTRY};
use super::subsurface_tree::Maker;
use super::*;
use smithay::reexports::wayland_server::backend::DisconnectReason;
use std::io::ErrorKind;
use std::sync::atomic::AtomicBool;

/// The objects of the raw client after its registry (2) and its first sync's callback (3).
const COMPOSITOR: u32 = 4;
const SURFACE: u32 = 5;
const SYNC: u32 = 6;

/// How long the flood lasts at most. The other clients must be served before it ends.
const FLOOD: Duration = Duration::from_secs(10);

/// How much the flooding client has written before the others start: more than a Unix socket's
/// buffer holds, so the compositor has been reading it.
const UNDER_WAY: usize = 1 << 20;

/// Binds the compositor and creates a surface on `wire`, and waits until both are done.
fn surface(run: &mut Running, wire: &mut Wire) {
    let name = wire.global("wl_compositor");
    let mut args = vec![name];
    args.extend(string("wl_compositor"));
    args.extend([4, COMPOSITOR]);
    wire.send(REGISTRY, 0, &args);
    // wl_compositor.create_surface, then wl_display.sync.
    wire.send(COMPOSITOR, 0, &[SURFACE]);
    wire.send(1, 0, &[SYNC]);
    wire.pump(run, "the surface is created", |wire| answered(wire, SYNC));
}

/// Whether the callback `id` is done.
pub(super) fn answered(wire: &Wire, id: u32) -> bool {
    wire.events
        .iter()
        .any(|(object, opcode, _)| (*object, *opcode) == (id, 0))
}

/// The bytes of one read's worth of requests on `SURFACE`: 169 `wl_surface.damage` and one
/// `wl_surface.commit`, which applies the damage, so that a flood keeps no state growing.
fn chunk() -> Vec<u8> {
    let damage = [SURFACE, 24 << 16 | 2, 0, 0, 1, 1];
    let commit = [SURFACE, 8 << 16 | 6];
    std::iter::repeat_n(damage.as_slice(), 169)
        .chain([commit.as_slice()])
        .flatten()
        .flat_map(|word| word.to_ne_bytes())
        .collect()
}

/// A flood of `chunk`s on `stream` from a thread of its own, until `FLOOD` has passed or `stop`
/// is set; `written` counts the bytes, `over` says that it has ended.
struct Flood {
    stop: Arc<AtomicBool>,
    over: Arc<AtomicBool>,
    written: Arc<AtomicUsize>,
    thread: std::thread::JoinHandle<()>,
}

impl Flood {
    fn start(stream: UnixStream) -> Self {
        let (stop, over, written) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicUsize::new(0)),
        );
        let (thread_stop, thread_over, thread_written) =
            (stop.clone(), over.clone(), written.clone());
        let mut stream = stream;
        stream.set_nonblocking(false).expect("blocking");
        // A write that waits rechecks the clock and `stop`.
        stream
            .set_write_timeout(Some(Duration::from_millis(50)))
            .expect("write timeout");
        let thread = std::thread::spawn(move || {
            let bytes = chunk();
            let until = Instant::now() + FLOOD;
            let mut at = 0;
            while !thread_stop.load(Ordering::Relaxed) && Instant::now() < until {
                match stream.write(&bytes[at..]) {
                    Ok(count) => {
                        thread_written.fetch_add(count, Ordering::Relaxed);
                        at = (at + count) % bytes.len();
                    }
                    Err(error)
                        if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                    Err(error) => panic!("the flood: {error}"),
                }
            }
            thread_over.store(true, Ordering::Relaxed);
        });
        Self {
            stop,
            over,
            written,
            thread,
        }
    }

    fn end(self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().expect("the flood's thread");
    }
}

/// While one client floods the compositor with requests, another maps a window, has its frame,
/// locks the session and commits its lock surface, all before the flood ends.
#[test]
fn a_flooding_client_does_not_starve_the_others() {
    let mut run = Running::start(None);
    let mut wire = Wire::connect(&mut run);
    surface(&mut run, &mut wire);
    let flood = Flood::start(wire.stream.try_clone().expect("the raw client's socket"));
    let started = Instant::now();
    while flood.written.load(Ordering::Relaxed) < UNDER_WAY {
        assert!(started.elapsed() < TIMEOUT, "the flood is not under way");
        run.event_loop
            .dispatch(Some(Duration::from_millis(5)), &mut run.state)
            .expect("dispatch");
    }

    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let (window, _) = local.window.clone().expect("a window");
    let qh = local.queue.handle();
    window.frame(&qh, ());
    local.client.frame_done = false;
    window.commit();
    local.pump(&mut run, "the window's frame callback", |client, _| {
        client.frame_done
    });

    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let shm: wl_shm::WlShm = local.bind(1);
    let output: wl_output::WlOutput = local.bind(4);
    let locks: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = local.bind(1);
    let lock = locks.lock(&qh, ());
    local.pump(&mut run, "the session is locked", |client, _| client.locked);
    let surface = compositor.create_surface(&qh, ());
    let lock_surface = lock.get_lock_surface(&surface, &output, &qh, ());
    local.pump(&mut run, "the lock surface is configured", |client, _| {
        client.lock_configure.is_some()
    });
    let (serial, width, height) = local.client.lock_configure.expect("a configure");
    lock_surface.ack_configure(serial);
    let (buffer, _) = local.buffer(&shm, width as i32, height as i32, [0, 0, 0, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    local.roundtrip(&mut run);

    assert!(
        !flood.over.load(Ordering::Relaxed),
        "the other client was served only once the flood had ended"
    );
    flood.end();
    run.stop();
}

/// A burst of many reads' worth of requests, written at once and followed by a sync, is served to
/// its end although the client then writes nothing more: no request waits in the backend's
/// buffer for a read that the socket will not wake.
#[test]
fn a_burst_longer_than_one_read_is_served_to_its_end() {
    let mut run = Running::start(None);
    let mut wire = Wire::connect(&mut run);
    surface(&mut run, &mut wire);
    let bytes = chunk().repeat(12);
    wire.stream.write_all(&bytes).expect("the burst");
    wire.send(1, 0, &[SYNC + 1]);
    wire.pump(&mut run, "the sync after the burst is answered", |wire| {
        answered(wire, SYNC + 1)
    });
    run.stop();
}

/// How many turns of the event loop another client may wait while one's burst is served: the one
/// under way, its own, and as many again for a slow machine.
const TURNS: usize = 4;

/// One turn of the event loop.
fn turn(run: &mut Running) {
    run.event_loop
        .dispatch(Some(Duration::from_millis(5)), &mut run.state)
        .expect("dispatch");
}

/// Sends a sync, and says how many were answered before it.
fn sync(local: &Local) -> u32 {
    let display = local.connection.display();
    display.sync(&local.queue.handle(), Synced);
    local.connection.flush().expect("flush");
    local.client.synced
}

/// Takes in what the compositor has sent, without a wait.
fn receive(local: &mut Local) {
    if let Some(guard) = local.queue.prepare_read() {
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => panic!("receive: {error}"),
        }
    }
    local
        .queue
        .dispatch_pending(&mut local.client)
        .expect("client dispatch");
}

/// A client whose burst, fewer bytes than one read takes and with a sync at its end, is work for
/// more than `TURNS` passes on any machine, since each of its commits is made to take a while; how
/// many syncs were answered before it.
fn bursting(run: &mut Running) -> (Maker, u32) {
    let maker = Maker::new(run);
    let window = maker.window.clone();
    let served = maker.local.server_window(run, &window);
    let served = served.toplevel().expect("a toplevel").wl_surface().clone();
    smithay::wayland::compositor::add_pre_commit_hook::<State, _>(&served, |_, _, _| {
        std::thread::sleep(Duration::from_micros(100));
    });
    for _ in 0..500 {
        window.commit();
    }
    let synced = sync(&maker.local);
    (maker, synced)
}

/// The event loop has nothing left to come back for: its turns wait for their time.
fn rests(run: &mut Running) {
    let (started, mut turns) = (Instant::now(), 0);
    while started.elapsed() < Duration::from_millis(200) {
        turn(run);
        turns += 1;
    }
    assert!(turns < 100, "{turns} turns with nothing to serve");
}

/// A burst read at once is not served at once: the other client has its turn while it lasts.
#[test]
fn a_long_burst_leaves_the_others_their_turn() {
    let mut run = Running::start(None);
    let mut other = Local::connect(&mut run, None);
    let (mut maker, synced) = bursting(&mut run);
    let before = sync(&other);
    let mut turns = 0;
    while other.client.synced == before {
        turn(&mut run);
        turns += 1;
        assert!(turns <= TURNS, "the other client waits");
        receive(&mut other);
    }
    receive(&mut maker.local);
    assert_eq!(
        maker.local.client.synced, synced,
        "the burst was served first"
    );
    run.stop();
}

/// The requests of a burst that wait for their turn are served to the last, although the client
/// writes nothing more, and the event loop rests after them.
#[test]
fn a_long_burst_is_served_to_its_end_and_the_loop_rests() {
    let mut run = Running::start(None);
    let (mut maker, synced) = bursting(&mut run);
    turn(&mut run);
    receive(&mut maker.local);
    assert_eq!(maker.local.client.synced, synced, "served in one turn");
    maker.local.pump(&mut run, "the burst's end", |client, _| {
        client.synced > synced
    });
    rests(&mut run);
    run.stop();
}

/// A client that closes its connection, or that the compositor ends, while its requests wait
/// leaves, the others are served, and the event loop rests.
#[test]
fn a_client_gone_with_requests_waiting_leaves_nothing_behind() {
    let mut run = Running::start(None);
    let mut other = Local::connect(&mut run, None);
    for killed in [false, true] {
        let (mut maker, synced) = bursting(&mut run);
        turn(&mut run);
        receive(&mut maker.local);
        assert_eq!(maker.local.client.synced, synced, "served in one turn");
        let id = maker.local.id.clone().expect("an id");
        let clients = run.state.display_handle.backend_handle();
        if killed {
            clients.kill_client(id.clone(), DisconnectReason::ConnectionClosed);
        } else {
            drop(maker);
        }
        other.roundtrip(&mut run);
        other.pump(&mut run, "the client is gone", |_, _| {
            clients.get_client_data(id.clone()).is_err()
        });
        rests(&mut run);
    }
    run.stop();
}
