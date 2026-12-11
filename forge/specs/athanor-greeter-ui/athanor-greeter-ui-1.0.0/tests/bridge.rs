//! The bridge between the greetd conversation, on the tokio worker, and the screen, against a
//! greetd that plays a script (the plan of 2026-11-26, P3): a prompt and its answer, a question
//! left unanswered when the person goes back, two steps, and PAM's error then a success. The
//! screen's side is played on the test's thread, as Sal's loop plays it.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use athanor_greeter_ui::auth::{authenticate_interactive, Outcome, Prompt, Session};
use athanor_greeter_ui::bridge::{Bridge, Checked, Screen, ToScreen};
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
            let frame = serde_json::to_vec(&reply).expect("a reply");
            stream
                .write_all(&(frame.len() as u32).to_ne_bytes())
                .expect("the length");
            stream.write_all(&frame).expect("the reply");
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
    checked: Checked,
    _ping: calloop::ping::PingSource,
}

impl Card {
    fn new(sessions: &'static [Session]) -> Card {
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
            checked: Checked::new(sessions),
            _ping: source,
        }
    }

    /// Starts sign-in `attempt` of `user` on the worker, as the screen starts one.
    fn sign_in(&self, attempt: u64, user: &str, password: Option<&str>) {
        let bridge = Bridge::new(attempt, self.screen.clone(), self.checked.clone());
        let screen = self.screen.clone();
        let user = user.to_string();
        let password = password.map(|p| Zeroizing::new(p.to_string()));
        self.runtime.spawn(async move {
            let typed = password.as_ref().map(|p| p.as_str());
            let outcome = authenticate_interactive(&user, typed, &bridge).await;
            screen.send(ToScreen::Ended(attempt, outcome));
        });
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

#[test]
fn the_conversation_reaches_the_screen_and_its_answers_come_back() {
    let dir = std::env::temp_dir().join(format!("greeter-bridge-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a directory");
    let socket: PathBuf = dir.join("greetd.sock");
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).expect("the socket");
    // The only test of this binary: the variable is read by each sign-in.
    std::env::set_var("GREETD_SOCK", &socket);
    let card = Card::new(&[Session::Own, Session::CosmicComp]);

    // Two steps: the card's password answers PAM's first secret question, and a one-time
    // code is put to the person, who checks the other session meanwhile; StartSession then
    // carries the session checked when it is sent.
    let fake = greetd(
        &listener,
        vec![
            message(AuthMessageType::Secret, "Password:"),
            message(AuthMessageType::Visible, "One-time code:"),
            Response::Success,
            Response::Success,
        ],
    );
    card.sign_in(1, "ada", Some(PASSWORD));
    assert!(matches!(next(&card.messages), ToScreen::Progress(1, _)));
    match next(&card.messages) {
        ToScreen::Ask(1, Prompt::Visible(text), reply) => {
            assert_eq!(text, "One-time code:");
            card.checked.set(Session::CosmicComp);
            card.checked.set(Session::Own);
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
    assert_eq!(start["cmd"][0], Session::Own.command(), "the checked entry's path");

    // Back: the screen drops the question's sender, the answer is None, and the session is
    // cancelled.
    let fake = greetd(
        &listener,
        vec![
            message(AuthMessageType::Secret, "Password:"),
            Response::Success,
        ],
    );
    card.sign_in(2, "bea", None);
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

    // PAM's error line, then a success: the line reaches the screen, and the session started is
    // the one checked when StartSession is sent, cosmic-comp's now.
    let fake = greetd(
        &listener,
        vec![
            message(AuthMessageType::Secret, "Password:"),
            message(AuthMessageType::Error, "Your password expires in 3 days"),
            Response::Success,
            Response::Success,
        ],
    );
    card.checked.set(Session::CosmicComp);
    card.sign_in(3, "ada", Some(PASSWORD));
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
    assert_eq!(start["cmd"][0], Session::CosmicComp.command());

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
    card.sign_in(4, "ada", Some(PASSWORD));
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
