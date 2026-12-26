//! The bridge between the greetd conversation, on a thread of its own, and the screen, against a
//! greetd that plays a script (the plan of 2026-11-26, P3): a prompt and its answer, a question
//! left unanswered when the person goes back, two steps, PAM's error then a success, and a greetd
//! that stops answering at each step. The screen's side is played on the test's thread, as Sal's
//! loop plays it.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use athanor_greeter_ui::auth::{Outcome, Prompt};
use athanor_greeter_ui::bridge::{self, Screen, ToScreen};
use athanor_greeter_ui::model::Stage;
use greetd_ipc::{AuthMessageType, ErrorType, Response};
use zeroize::Zeroizing;

const PASSWORD: &str = "correct horse";

fn read_frame(stream: &mut UnixStream) -> std::io::Result<serde_json::Value> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len)?;
    let mut frame = vec![0u8; u32::from_ne_bytes(len) as usize];
    stream.read_exact(&mut frame)?;
    serde_json::from_slice(&frame).map_err(std::io::Error::other)
}

fn write_frame(stream: &mut UnixStream, reply: &Response) {
    let frame = serde_json::to_vec(reply).expect("a reply");
    stream
        .write_all(&(frame.len() as u32).to_ne_bytes())
        .expect("the length");
    stream.write_all(&frame).expect("the reply");
}

/// A listening socket of its own for the test `name`.
fn socket(name: &str) -> (UnixListener, PathBuf) {
    let path = std::env::temp_dir().join(format!("greeter-{name}-{}", std::process::id()));
    // Left by an earlier run with this process's number, if any.
    let _ = std::fs::remove_file(&path);
    (UnixListener::bind(&path).expect("the socket"), path)
}

/// A greetd on `listener` for one connection: for each reply of `script` it reads one request
/// and writes the reply, then reads what else comes until the greeter closes. Its thread
/// returns every request.
fn greetd(
    listener: &UnixListener,
    script: Vec<Response>,
) -> std::thread::JoinHandle<Vec<serde_json::Value>> {
    let listener = listener.try_clone().expect("the listener");
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the greeter connects");
        let mut requests = Vec::new();
        for reply in script {
            requests.push(read_frame(&mut stream).expect("a request"));
            write_frame(&mut stream, &reply);
        }
        while let Ok(extra) = read_frame(&mut stream) {
            requests.push(extra);
        }
        requests
    })
}

fn message(kind: AuthMessageType, text: &str) -> Response {
    Response::AuthMessage {
        auth_message_type: kind,
        auth_message: text.to_string(),
    }
}

/// The next message to the screen.
fn next(messages: &Receiver<ToScreen>) -> ToScreen {
    messages
        .recv_timeout(Duration::from_secs(20))
        .expect("a message for the screen")
}

/// The screen's side of a sign-in.
struct Card {
    runtime: tokio::runtime::Runtime,
    screen: Screen,
    messages: Receiver<ToScreen>,
    _ping: calloop::ping::PingSource,
}

impl Card {
    fn new() -> Card {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let (ping, source) = calloop::ping::make_ping().expect("a ping");
        let (sender, messages) = channel();
        Card {
            runtime,
            screen: Screen::new(sender, ping),
            messages,
            _ping: source,
        }
    }

    /// Starts sign-in `attempt` of `user` at the greetd on `socket`, as the screen starts one.
    fn sign_in(&self, socket: &Path, attempt: u64, user: &str, password: Option<&str>) {
        bridge::sign_in(
            self.runtime.handle(),
            &self.screen,
            socket.to_path_buf(),
            (attempt, Stage::default()),
            user.to_string(),
            password.map(|p| Zeroizing::new(p.to_string())),
        );
    }

    /// How the sign-in ended, past its lines.
    fn ended(&self) -> Result<Outcome, String> {
        loop {
            if let ToScreen::Ended(_, outcome) = next(&self.messages) {
                return outcome;
            }
        }
    }
}

fn responses(requests: &[serde_json::Value]) -> Vec<Option<String>> {
    requests
        .iter()
        .filter(|r| r["type"] == "post_auth_message_response")
        .map(|r| r["response"].as_str().map(str::to_string))
        .collect()
}

fn kinds(requests: &[serde_json::Value]) -> Vec<String> {
    requests
        .iter()
        .map(|r| r["type"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// A greetd that never answers a request, whichever the sign-in has reached, leaves the
/// runtime's one worker to the clock, the seal and the power buttons.
#[test]
fn a_sign_in_without_an_answer_stops_nothing_else() {
    let question = || message(AuthMessageType::Secret, "Password:");
    let refused = Response::Error {
        error_type: ErrorType::AuthError,
        description: "pam_authenticate: AUTH_ERR".to_string(),
    };
    // What greetd answers before it stops, and the request that then waits.
    let steps = [
        ("create_session", vec![]),
        ("post_auth_message_response", vec![question()]),
        ("start_session", vec![question(), Response::Success]),
        ("cancel_session", vec![question(), refused]),
    ];
    let (listener, path) = socket("silent");
    for (waits, script) in steps {
        let card = Card::new();
        let greetd = listener.try_clone().expect("the listener");
        let (asked, request) = channel();
        std::thread::spawn(move || {
            let (mut stream, _) = greetd.accept().expect("the greeter connects");
            for reply in script {
                read_frame(&mut stream).expect("a request");
                write_frame(&mut stream, &reply);
            }
            let last = read_frame(&mut stream).expect("the request that waits");
            // The stream goes with it: open, and silent, until the test drops it.
            asked.send((last, stream)).expect("the test");
        });
        card.sign_in(&path, 1, "ada", Some(PASSWORD));
        let (last, stream) = request
            .recv_timeout(Duration::from_secs(20))
            .expect("the request that waits");
        assert_eq!(last["type"], waits);
        assert_runs(&card, waits);
        drop(stream);
        assert!(card.ended().is_err(), "{waits}: greetd closed");
    }

    // A greetd that does not even take the connection.
    let card = Card::new();
    card.sign_in(&path, 1, "ada", Some(PASSWORD));
    assert_runs(&card, "connect");
    let (mut stream, _) = listener.accept().expect("the greeter had connected");
    let first = read_frame(&mut stream).expect("a request");
    assert_eq!(first["type"], "create_session");
    drop(stream);
    assert!(card.ended().is_err(), "greetd closed");
    let _ = std::fs::remove_file(&path);
}

/// Another task runs on `card`'s runtime while its sign-in waits at `step`.
fn assert_runs(card: &Card, step: &str) {
    let (done, ran) = channel();
    card.runtime.spawn(async move { done.send(()) });
    assert!(
        ran.recv_timeout(Duration::from_secs(5)).is_ok(),
        "{step}: the sign-in holds the runtime's worker"
    );
}

#[test]
fn the_conversation_reaches_the_screen_and_its_answers_come_back() {
    let (listener, socket) = socket("bridge");
    let card = Card::new();

    // Two steps: the card's password answers PAM's first secret question, and a one-time
    // code is put to the person; StartSession then carries the one session's command.
    let fake = greetd(
        &listener,
        vec![
            message(AuthMessageType::Secret, "Password:"),
            message(AuthMessageType::Visible, "One-time code:"),
            Response::Success,
            Response::Success,
        ],
    );
    card.sign_in(&socket, 1, "ada", Some(PASSWORD));
    assert!(matches!(next(&card.messages), ToScreen::Progress(1, _)));
    match next(&card.messages) {
        ToScreen::Ask(1, Prompt::Visible(text), reply) => {
            assert_eq!(text, "One-time code:");
            assert!(reply.send(Zeroizing::new("123456".to_string())).is_ok());
        }
        _ => panic!("the question was not put to the screen"),
    }
    assert!(matches!(
        next(&card.messages),
        ToScreen::Ended(1, Ok(Outcome::SignedIn))
    ));
    let requests = fake.join().expect("greetd");
    assert_eq!(
        responses(&requests),
        [Some(PASSWORD.to_string()), Some("123456".to_string())]
    );
    let start = requests.last().expect("StartSession");
    assert_eq!(start["type"], "start_session");
    assert_eq!(
        start["cmd"],
        serde_json::json!(["/usr/bin/athanor-sulphur-session"])
    );

    // Back: the screen drops the question's sender, the answer is None, and the session is
    // cancelled.
    let fake = greetd(
        &listener,
        vec![
            message(AuthMessageType::Secret, "Password:"),
            Response::Success,
        ],
    );
    card.sign_in(&socket, 2, "bea", None);
    match next(&card.messages) {
        ToScreen::Ask(2, Prompt::Secret(text), reply) => {
            assert_eq!(text, "Password:");
            drop(reply);
        }
        _ => panic!("the question was not put to the screen"),
    }
    assert!(matches!(
        next(&card.messages),
        ToScreen::Ended(2, Ok(Outcome::Cancelled))
    ));
    let requests = fake.join().expect("greetd");
    assert_eq!(kinds(&requests), ["create_session", "cancel_session"]);

    // PAM's error line, then a success: the line reaches the screen, and the session starts.
    let fake = greetd(
        &listener,
        vec![
            message(AuthMessageType::Secret, "Password:"),
            message(AuthMessageType::Error, "Your password expires in 3 days"),
            Response::Success,
            Response::Success,
        ],
    );
    card.sign_in(&socket, 3, "ada", Some(PASSWORD));
    assert!(matches!(next(&card.messages), ToScreen::Progress(3, _)));
    assert!(matches!(
        next(&card.messages),
        ToScreen::Error(3, text) if text == "Your password expires in 3 days"
    ));
    assert!(matches!(
        next(&card.messages),
        ToScreen::Ended(3, Ok(Outcome::SignedIn))
    ));
    let requests = fake.join().expect("greetd");
    assert_eq!(responses(&requests), [Some(PASSWORD.to_string()), None]);
    let start = requests.last().expect("StartSession");
    assert_eq!(start["type"], "start_session");
    assert_eq!(
        start["cmd"],
        serde_json::json!(["/usr/bin/athanor-sulphur-session"])
    );

    // A refusal after PAM's error line: the line is the reason, and the session is cancelled.
    let fake = greetd(
        &listener,
        vec![
            message(AuthMessageType::Secret, "Password:"),
            message(AuthMessageType::Error, "Your account has expired"),
            Response::Error {
                error_type: ErrorType::AuthError,
                description: "pam_authenticate: AUTH_ERR".to_string(),
            },
            Response::Success,
        ],
    );
    card.sign_in(&socket, 4, "ada", Some(PASSWORD));
    assert!(matches!(next(&card.messages), ToScreen::Progress(4, _)));
    assert!(matches!(next(&card.messages), ToScreen::Error(4, _)));
    match next(&card.messages) {
        ToScreen::Ended(4, Err(reason)) => assert_eq!(reason, "Your account has expired"),
        _ => panic!("the refusal did not reach the screen"),
    }
    let requests = fake.join().expect("greetd");
    assert_eq!(
        kinds(&requests).last().map(String::as_str),
        Some("cancel_session")
    );
    let _ = std::fs::remove_file(&socket);
}
