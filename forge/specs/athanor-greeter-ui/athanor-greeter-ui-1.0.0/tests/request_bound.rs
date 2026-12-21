//! The bound of the request frame that carries the password to greetd (doc_lock_and_prompts.md,
//! LP18 step 4): a frame of exactly 4096 bytes, its JSON envelope included, goes out whole, and
//! one byte more is refused before anything reaches the socket.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

use athanor_greeter_ui::auth::send_request;
use greetd_ipc::{Request, Response};

/// The bound, in bytes of the serialised frame, without the 4-byte length prefix.
const BOUND: usize = 4096;

fn answer(text: String) -> Request {
    Request::PostAuthMessageResponse {
        response: Some(text),
    }
}

/// An answer of ASCII letters, which JSON does not escape, whose frame is `frame` bytes long.
fn answer_of_frame(frame: usize) -> Request {
    let envelope = serde_json::to_vec(&answer(String::new()))
        .expect("an empty answer serialises")
        .len();
    answer("a".repeat(frame - envelope))
}

#[test]
fn a_frame_of_4096_bytes_is_sent_whole() {
    let (mut greeter, mut greetd) = UnixStream::pair().expect("a socket pair");
    let peer = std::thread::spawn(move || {
        let mut len = [0u8; 4];
        greetd.read_exact(&mut len).expect("the length");
        let mut frame = vec![0u8; u32::from_ne_bytes(len) as usize];
        greetd.read_exact(&mut frame).expect("the frame");
        let reply = serde_json::to_vec(&Response::Success).expect("a reply");
        greetd
            .write_all(&(reply.len() as u32).to_ne_bytes())
            .expect("the reply length");
        greetd.write_all(&reply).expect("the reply");
        frame
    });
    let request = answer_of_frame(BOUND);
    let sent = send_request(&mut greeter, &request);
    // Closed before the join: a send that failed leaves the peer at the end of the stream, so the
    // test fails at once instead of waiting on a frame that never comes.
    drop(greeter);
    let frame = peer.join().expect("the peer");
    assert!(matches!(sent, Ok(Response::Success)), "{sent:?}");
    assert_eq!(frame.len(), BOUND);
    assert_eq!(
        frame,
        serde_json::to_vec(&request).expect("the request serialises")
    );
}

#[test]
fn a_frame_of_4097_bytes_is_refused_before_anything_is_sent() {
    let (mut greeter, greetd) = UnixStream::pair().expect("a socket pair");
    let err = send_request(&mut greeter, &answer_of_frame(BOUND + 1))
        .expect_err("a frame past the bound must be refused");
    assert!(err.contains("request larger than"), "{err}");
    drop(greeter);
    let mut sent = Vec::new();
    (&greetd)
        .read_to_end(&mut sent)
        .expect("the peer reads to EOF");
    assert!(sent.is_empty(), "{} bytes reached the socket", sent.len());
}
