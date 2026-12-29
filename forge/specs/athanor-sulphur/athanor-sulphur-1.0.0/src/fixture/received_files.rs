//! The files a client sends ahead of the requests that take them are bounded, as in libwayland:
//! a client past the bound is disconnected and its files are closed
//! (vendor/wayland-backend/PATCHES.md, change 5).

use super::flood::answered;
use super::null_arguments::{string, Wire, REGISTRY};
use super::*;
use smithay::reexports::rustix;
use std::io::{ErrorKind, IoSlice, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd};

/// The most files one message carries, as in both client libraries.
const PER_MESSAGE: usize = 28;

/// The bound: the files that libwayland's server, by default, keeps for a client.
const BOUND: usize = 1024;

/// Raises the limit on open files as the compositor does, and checks that it holds the files of
/// these tests: below that, the kernel drops files and the bound is never reached.
fn room_for_files() {
    crate::open_files::raise();
    let limit = rustix::process::getrlimit(rustix::process::Resource::Nofile);
    let room = limit
        .current
        .is_none_or(|most| most >= 4 * u64::try_from(BOUND).expect("a small bound"));
    assert!(
        room,
        "the hard limit on open files is too low for this test: {limit:?}"
    );
}

/// Sends `bytes` with `count` copies of `file` in one message; whether the peer still reads.
fn send_with(wire: &Wire, bytes: &[u8], file: BorrowedFd<'_>, count: usize) -> bool {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(PER_MESSAGE))];
    let mut control = rustix::net::SendAncillaryBuffer::new(&mut space);
    let files = vec![file; count];
    assert!(control.push(rustix::net::SendAncillaryMessage::ScmRights(&files)));
    match rustix::net::sendmsg(
        &wire.stream,
        &[IoSlice::new(bytes)],
        &mut control,
        rustix::net::SendFlags::NOSIGNAL,
    ) {
        Ok(sent) => {
            assert_eq!(sent, bytes.len(), "a whole message");
            true
        }
        Err(rustix::io::Errno::PIPE) => false,
        Err(error) => panic!("sendmsg: {error}"),
    }
}

/// The bytes of a request.
fn request(object: u32, opcode: u32, args: &[u32]) -> Vec<u8> {
    let size = u32::try_from(8 + 4 * args.len()).expect("a short request");
    [object, size << 16 | opcode]
        .iter()
        .chain(args)
        .flat_map(|word| word.to_ne_bytes())
        .collect()
}

/// A client whose requests take no file sends files with each of them: past the bound it is
/// disconnected, every one of its files is closed, and the others are served still.
#[test]
fn files_no_request_takes_end_only_their_client() {
    room_for_files();
    let mut run = Running::start(None);
    let mut wire = Wire::connect(&mut run);
    let (mut kept, sent) = UnixStream::pair().expect("a socket pair");
    kept.set_nonblocking(true).expect("non-blocking");
    let mut files = 0;
    // wl_display.sync, whose signature has no file.
    for id in 4.. {
        if wire.closed || files > BOUND + PER_MESSAGE {
            break;
        }
        if !send_with(&wire, &request(1, 0, &[id]), sent.as_fd(), PER_MESSAGE) {
            break;
        }
        files += PER_MESSAGE;
        wire.pump(
            &mut run,
            "the sync is answered or the client is gone",
            |wire| wire.closed || answered(wire, id),
        );
    }
    assert!(
        wire.closed,
        "{files} files wait and the client is served still"
    );
    assert!(
        files > BOUND,
        "disconnected at {files} files, within the bound"
    );
    drop(sent);
    let read = kept.read(&mut [0; 1]);
    assert!(
        matches!(read, Ok(0)),
        "a file of the client is open still: {read:?}"
    );

    let local = Local::connect(&mut run, None);
    assert!(
        local
            .client
            .globals
            .iter()
            .any(|(_, interface, _)| interface == "wl_compositor"),
        "a client after it is served"
    );
    run.stop();
}

/// A client library with many files to send writes them ahead of the requests that take them, a
/// byte with each group. With as many waiting as the bound, all reach their requests.
#[test]
fn files_ahead_of_their_requests_are_served_up_to_the_bound() {
    room_for_files();
    let mut run = Running::start(None);
    let mut wire = Wire::connect(&mut run);
    let name = wire.global("wl_shm");
    let mut args = vec![name];
    args.extend(string("wl_shm"));
    args.extend([1, 4]);
    wire.send(REGISTRY, 0, &args);
    let memory = rustix::fs::memfd_create("pool", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
    rustix::fs::ftruncate(&memory, 4096).expect("ftruncate");

    // wl_shm.create_pool, one file each. The bytes that come with the files make two whole
    // requests before the last group is read, so that the bound is what waits after it.
    let first = 5;
    let count = BOUND + 2;
    assert_eq!(
        count.div_ceil(PER_MESSAGE).saturating_sub(1) / request(4, 0, &[0, 0]).len(),
        2
    );
    let end = first + u32::try_from(count).expect("a small bound");
    let bytes: Vec<u8> = (first..end)
        .flat_map(|id| request(4, 0, &[id, 4096]))
        .collect();
    let mut written = 0;
    let mut files = count;
    while files > 0 {
        let count = files.min(PER_MESSAGE);
        assert!(send_with(
            &wire,
            &bytes[written..=written],
            memory.as_fd(),
            count
        ));
        written += 1;
        files -= count;
    }
    let mut rest = &bytes[written..];
    while !rest.is_empty() {
        match wire.stream.write(rest) {
            Ok(count) => rest = &rest[count..],
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                run.event_loop
                    .dispatch(Some(Duration::from_millis(5)), &mut run.state)
                    .expect("dispatch");
            }
            Err(error) => panic!("the requests: {error}"),
        }
    }
    wire.send(1, 0, &[end]);
    wire.pump(&mut run, "every pool is made", |wire| {
        wire.closed || answered(wire, end)
    });
    assert!(!wire.closed, "{:?}", wire.events.last());
    run.stop();
}
