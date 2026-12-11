//! The greeter against a compositor that offers no layer shell, which this test plays over a
//! socket pair handed to it as `WAYLAND_SOCKET` (the plan of 2026-11-26, P3):
//!
//! - it refuses to run: the screen is a layer surface or nothing (doc_shell.md, SH4), and the
//!   run ends with Sal's error, which `main` turns into a non-zero exit. This replaces the GTK
//!   greeter's layer guard and its rig scene.
//! - the Wayland connection's descriptor is close-on-exec once the greeter holds it, read with
//!   `F_GETFD` while it talks, though the test hands it over without the flag: no program the
//!   greeter became would inherit its connection (section 4, T11, the first rule proposed with
//!   G1).

// fcntl(2) on the descriptor the greeter's connection holds, in this process.
#![allow(unsafe_code)]

use std::io::{Read, Write};
use std::os::fd::{IntoRawFd, RawFd};
use std::os::unix::net::UnixStream;

use athanor_greeter_ui::auth::Session;

/// A message to the client: `object`, `opcode` and the arguments, already encoded.
fn event(object: u32, opcode: u16, args: &[u8]) -> Vec<u8> {
    let size = u32::try_from(8 + args.len()).expect("a small message");
    let mut out = Vec::new();
    out.extend_from_slice(&object.to_ne_bytes());
    out.extend_from_slice(&((size << 16) | u32::from(opcode)).to_ne_bytes());
    out.extend_from_slice(args);
    out
}

fn uint(value: u32) -> Vec<u8> {
    value.to_ne_bytes().to_vec()
}

fn int(value: i32) -> Vec<u8> {
    value.to_ne_bytes().to_vec()
}

/// A Wayland string: its length with the NUL, its bytes, the NUL, padded to four bytes.
fn string(text: &str) -> Vec<u8> {
    let len = u32::try_from(text.len() + 1).expect("a short string");
    let mut out = len.to_ne_bytes().to_vec();
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

/// Reads a string argument at `at` of `args`: its text and the offset after it.
fn read_string(args: &[u8], at: usize) -> (String, usize) {
    let len = u32::from_ne_bytes(args[at..at + 4].try_into().expect("a length")) as usize;
    let text = String::from_utf8_lossy(&args[at + 4..at + 4 + len.saturating_sub(1)]).into_owned();
    let padded = len.next_multiple_of(4);
    (text, at + 4 + padded)
}

fn word(args: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes(args[at..at + 4].try_into().expect("a word"))
}

/// The globals offered: a compositor, shared memory and one output, and no layer shell.
const GLOBALS: [(u32, &str, u32); 3] = [
    (1, "wl_compositor", 4),
    (2, "wl_shm", 1),
    (3, "wl_output", 4),
];

/// Plays the compositor on `stream` until the client closes it; the flags `F_GETFD` read on
/// `client`, the client's end, when its first request came.
fn compositor(mut stream: UnixStream, client: RawFd) -> Option<i32> {
    let mut flags = None;
    let mut pending = Vec::new();
    let mut buffer = [0u8; 4096];
    let mut registry = None;
    let mut serial = 0;
    loop {
        let read = match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return flags,
            Ok(read) => read,
        };
        if flags.is_none() {
            // SAFETY: F_GETFD reads the flags of a descriptor number and touches no memory; the
            // client's end is open while the client talks on it.
            flags = Some(unsafe { libc::fcntl(client, libc::F_GETFD) });
        }
        pending.extend_from_slice(&buffer[..read]);
        while pending.len() >= 8 {
            let object = word(&pending, 0);
            let header = word(&pending, 4);
            let size = (header >> 16) as usize;
            let opcode = header & 0xffff;
            if size < 8 || pending.len() < size {
                break;
            }
            let args: Vec<u8> = pending[8..size].to_vec();
            pending.drain(..size);
            let mut out = Vec::new();
            match (object, opcode) {
                // wl_display.sync: the callback's done, then its id released.
                (1, 0) => {
                    let callback = word(&args, 0);
                    serial += 1;
                    out.extend(event(callback, 0, &uint(serial)));
                    out.extend(event(1, 1, &uint(callback)));
                }
                // wl_display.get_registry: the globals.
                (1, 1) => {
                    let id = word(&args, 0);
                    registry = Some(id);
                    for (name, interface, version) in GLOBALS {
                        let mut args = uint(name);
                        args.extend(string(interface));
                        args.extend(uint(version));
                        out.extend(event(id, 0, &args));
                    }
                }
                // wl_registry.bind: what each global says when bound.
                (object, 0) if Some(object) == registry => {
                    let name = word(&args, 0);
                    let (_, at) = read_string(&args, 4);
                    let id = word(&args, at + 4);
                    match name {
                        2 => {
                            out.extend(event(id, 0, &uint(0)));
                            out.extend(event(id, 0, &uint(1)));
                        }
                        3 => {
                            let mut geometry = int(0);
                            geometry.extend(int(0));
                            geometry.extend(int(300));
                            geometry.extend(int(200));
                            geometry.extend(int(0));
                            geometry.extend(string("Athanor"));
                            geometry.extend(string("Test"));
                            geometry.extend(int(0));
                            out.extend(event(id, 0, &geometry));
                            let mut mode = uint(3);
                            mode.extend(int(1280));
                            mode.extend(int(800));
                            mode.extend(int(60_000));
                            out.extend(event(id, 1, &mode));
                            out.extend(event(id, 3, &int(1)));
                            out.extend(event(id, 4, &string("TEST-1")));
                            out.extend(event(id, 2, &[]));
                        }
                        _ => {}
                    }
                }
                // Every other request is taken and not answered.
                _ => {}
            }
            if !out.is_empty() && stream.write_all(&out).is_err() {
                return flags;
            }
        }
    }
}

#[test]
fn without_a_layer_shell_the_greeter_refuses_to_run_and_its_connection_is_close_on_exec() {
    let (server, client) = UnixStream::pair().expect("a socket pair");
    let client = client.into_raw_fd();
    // Handed over without the flag, as a parent that starts the greeter with an inherited
    // socket does: the greeter's side sets it.
    // SAFETY: F_SETFD on a descriptor this test owns, and no memory is touched.
    let cleared = unsafe { libc::fcntl(client, libc::F_SETFD, 0) };
    assert_eq!(
        cleared, 0,
        "the flag is cleared before the greeter takes the socket"
    );
    // The only test of this binary: the variables are read once, by the greeter's connection.
    std::env::remove_var("WAYLAND_DISPLAY");
    std::env::set_var("WAYLAND_SOCKET", client.to_string());
    let compositor = std::thread::spawn(move || compositor(server, client));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("a runtime");
    let outcome =
        athanor_greeter_ui::ui::run(Vec::new(), &[Session::CosmicComp], runtime.handle().clone());
    let error = outcome.err().map(|error| error.to_string());
    assert_eq!(
        error.as_deref(),
        Some("not a layer surface: the compositor does not offer zwlr_layer_shell_v1"),
        "the greeter runs only as a layer surface"
    );
    let flags = compositor.join().expect("the compositor");
    let flags = flags.expect("the greeter talked to the compositor");
    assert_eq!(
        flags & libc::FD_CLOEXEC,
        libc::FD_CLOEXEC,
        "flags {flags:#x}"
    );
}
