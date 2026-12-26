use athanor_auth::{Refusal, Secret};
use greetd_ipc::{AuthMessageType, Request, Response};
use std::io::Read;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use zeroize::{Zeroize, Zeroizing};

use crate::i18n::{tr, tr_with};
use crate::model::Stage;

/// The largest greetd reply this greeter will allocate for. A greetd frame is a short
/// JSON object -- a response type, an auth message, at worst an error description -- so
/// a megabyte is orders of magnitude more than any legitimate reply and still small
/// enough that a malformed length prefix cannot exhaust memory: with `panic = "abort"`
/// a failed allocation would kill the greeter, and greetd would restart it until its
/// start limit. The length is peer-controlled, and the peer is trusted only as far as
/// the socket bound into the sandbox from outside.
const MAX_REPLY_BYTES: u32 = 1024 * 1024;

/// The largest request frame this greeter sends: the capacity of athanor-auth's `Secret`, which
/// it is serialised into. The longest is a `PostAuthMessageResponse` carrying a password; 4 KiB
/// covers any password a person types, and a longer one is refused, never reallocated.
const REQUEST_BUFFER_BYTES: usize = athanor_auth::MAX_LINE;

pub fn send_request(stream: &mut UnixStream, req: &Request) -> Result<Response, String> {
    // The frame of a PostAuthMessageResponse carries the password in cleartext. athanor-auth's
    // `Secret` holds it in one allocation that never grows and is erased when it goes out of
    // scope, so no copy is left in freed heap. Its only write error is a full buffer.
    let mut json = Secret::new();
    serde_json::to_writer(&mut json, req).map_err(|e| {
        if e.is_io() {
            format!("request larger than {REQUEST_BUFFER_BYTES} bytes")
        } else {
            e.to_string()
        }
    })?;
    let len = (json.len() as u32).to_ne_bytes();
    stream.write_all(&len).map_err(|e| e.to_string())?;
    stream
        .write_all(json.as_bytes())
        .map_err(|e| e.to_string())?;

    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).map_err(|e| e.to_string())?;
    let reply_len = u32::from_ne_bytes(len_buf);
    if reply_len > MAX_REPLY_BYTES {
        // The unread body leaves the connection out of frame: a later request would read
        // part of it as a length and could wait forever. Closing the socket makes every
        // later request on it fail at once.
        if let Err(err) = stream.shutdown(std::net::Shutdown::Both) {
            tracing::warn!(error = %err, "the out-of-frame connection to greetd did not close");
        }
        return Err(tr_with(
            "The sign-in service sent a reply of {size} bytes, too large to read",
            "size",
            &reply_len.to_string(),
        ));
    }

    let mut reply_buf = vec![0u8; reply_len as usize];
    stream
        .read_exact(&mut reply_buf)
        .map_err(|e| e.to_string())?;

    serde_json::from_slice(&reply_buf).map_err(|e| e.to_string())
}

/// The session type the greeter asks greetd for. The badge on the greeter card reads it
/// from here, so what the card says and what the greeter requests cannot drift apart.
pub const SESSION_TYPE: &str = "wayland";

/// StartSession's `cmd`: the one session the greeter offers, on Athanor's own compositor
/// (doc_session.md, SN14 and SN15), whose package installs the script. It is in this code: no
/// file another package drops adds a login path.
pub const SESSION_COMMAND: &str = "/usr/bin/athanor-sulphur-session";

// A question PAM puts, through greetd, to the person at the greeter: athanor-auth's prompt
// kinds, shared with the lock (doc_lock_and_prompts.md D2, LP18 step 4).
pub use athanor_auth::Prompt;

/// The person's side of one greetd conversation. The greeter's window plays it; the tests
/// play it from a script.
pub trait Conversation {
    /// Shows the greeter's own line of progress, which the next step replaces.
    fn progress(&self, text: &str);
    /// Shows PAM's PAM_TEXT_INFO, kept until the next sign-in starts.
    fn info(&self, text: &str);
    /// Shows PAM's PAM_ERROR_MSG, kept until the next sign-in starts: a locked account or an
    /// expired password is told in PAM's words, not guessed from greetd's code.
    fn error(&self, text: &str);
    /// Puts `prompt` to the person and waits for the answer; None when none will come.
    fn ask(&self, prompt: Prompt) -> impl std::future::Future<Output = Option<Zeroizing<String>>>;
}

/// The most messages one login answers before the greeter gives up on it.
const MAX_AUTH_STEPS: usize = 15;

/// Answers greetd's pending message with `answer`. The copy greetd_ipc owns is erased as
/// soon as the frame is on the socket, before the result is propagated, so that no path
/// out leaves the answer in freed heap.
fn post_answer(stream: &mut UnixStream, answer: &str) -> Result<Response, String> {
    let mut req = Request::PostAuthMessageResponse {
        response: Some(answer.to_string()),
    };
    let sent = send_request(stream, &req);
    if let Request::PostAuthMessageResponse {
        response: Some(ref mut secret),
    } = req
    {
        secret.zeroize();
    }
    sent
}

/// Answers an informational or error message: greetd reads no text for them.
fn post_no_answer(stream: &mut UnixStream) -> Result<Response, String> {
    send_request(stream, &Request::PostAuthMessageResponse { response: None })
}

/// Cancels the session of a sign-in that failed, or that the person left or did not answer. What
/// greetd says against it goes to the log: nothing more can be done from here.
fn cancel_session(stream: &mut UnixStream) -> Result<(), String> {
    match send_request(stream, &Request::CancelSession)? {
        Response::Success => {}
        Response::Error { description, .. } => {
            tracing::warn!(error = %description, "greetd refused to cancel the sign-in's session");
        }
        Response::AuthMessage { .. } => {
            tracing::warn!("greetd answered the cancel of the sign-in's session with a question");
        }
    }
    Ok(())
}

/// How a sign-in that met no error ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// greetd started the session.
    SignedIn,
    /// The person left the sign-in, or PAM's question unanswered, and the session was cancelled.
    Cancelled,
}

/// Puts `prompt` to the person and answers greetd with their reply: greetd's next message,
/// or None when the person gave no reply or left the sign-in. Then the session is cancelled, so
/// that greetd is never left waiting on this connection.
async fn ask_and_answer<C: Conversation>(
    stream: &mut UnixStream,
    person: &C,
    stage: &Stage,
    prompt: Prompt,
) -> Result<Option<Response>, String> {
    match person.ask(prompt).await {
        Some(reply) if !stage.left() => post_answer(stream, &reply).map(Some),
        _ => {
            cancel_session(stream)?;
            Ok(None)
        }
    }
}

/// One login over an open greetd connection: creates the session for `username`, answers
/// PAM's messages by their type and never by their text, and starts [`SESSION_COMMAND`]
/// once greetd accepts. `password` is what was typed on an account's card; "Other user" has
/// none, and PAM's first secret question is put to the person.
///
/// A login that fails cancels its session. greetd 0.10 cancels nothing on its own, not on
/// an error and not when the connection closes cleanly, and refuses every later CreateSession
/// while one is still under configuration: without the cancel, one wrong password would
/// leave the greeter unable to sign anyone in until greetd restarts.
///
/// No time limit cuts it: greetd serves nobody else while PAM works, so a cut would free nothing.
/// `stage` says whether the person left the sign-in, read each time greetd answers.
async fn converse<C: Conversation>(
    stream: &mut UnixStream,
    stage: &Stage,
    username: &str,
    password: Option<&str>,
    person: &C,
) -> Result<Outcome, String> {
    let outcome = exchange(stream, stage, username, password, person).await;
    if outcome.is_err() {
        // greetd answers a cancel with no session under configuration with success, so
        // this is safe whichever step failed.
        if let Err(err) = cancel_session(stream) {
            tracing::warn!(error = %err, "the failed sign-in's session could not be cancelled");
        }
    }
    outcome
}

/// The exchange of `converse`, which cancels the session when this fails.
async fn exchange<C: Conversation>(
    stream: &mut UnixStream,
    stage: &Stage,
    username: &str,
    password: Option<&str>,
    person: &C,
) -> Result<Outcome, String> {
    let mut resp = send_request(
        stream,
        &Request::CreateSession {
            username: username.to_string(),
        },
    )?;
    // The password typed on the card answers PAM's first secret question and no other: a
    // further one (a new password, its confirmation) is put to the person in PAM's words. An
    // empty one answers nothing: PAM would count it as a wrong password.
    let mut password = password.filter(|password| !password.is_empty());
    // PAM's own error lines, which are the reason of a refusal that follows them.
    let mut pam_errors = Vec::new();
    for _ in 0..MAX_AUTH_STEPS {
        if stage.left() {
            cancel_session(stream)?;
            return Ok(Outcome::Cancelled);
        }
        resp = match resp {
            Response::AuthMessage {
                auth_message_type,
                auth_message,
            } => match auth_message_type {
                AuthMessageType::Info => {
                    person.info(&auth_message);
                    post_no_answer(stream)?
                }
                AuthMessageType::Error => {
                    person.error(&auth_message);
                    pam_errors.push(auth_message);
                    post_no_answer(stream)?
                }
                AuthMessageType::Secret => match password.take() {
                    Some(password) => {
                        person.progress(&tr("Checking your credentials…"));
                        // The person may have left since the check above.
                        if stage.left() {
                            cancel_session(stream)?;
                            return Ok(Outcome::Cancelled);
                        }
                        post_answer(stream, password)?
                    }
                    None => {
                        let prompt = Prompt::Secret(auth_message);
                        match ask_and_answer(stream, person, stage, prompt).await? {
                            Some(resp) => resp,
                            None => return Ok(Outcome::Cancelled),
                        }
                    }
                },
                AuthMessageType::Visible => {
                    let prompt = Prompt::Visible(auth_message);
                    match ask_and_answer(stream, person, stage, prompt).await? {
                        Some(resp) => resp,
                        None => return Ok(Outcome::Cancelled),
                    }
                }
            },
            Response::Success => {
                // The person may have left since the check above.
                if !stage.start() {
                    cancel_session(stream)?;
                    return Ok(Outcome::Cancelled);
                }
                // The password goes to greetd and nowhere else: PAM, run by greetd for the
                // session it is about to start, is what unlocks the keyring.
                let req = Request::StartSession {
                    cmd: vec![SESSION_COMMAND.to_string()],
                    env: vec![
                        format!("XDG_SESSION_TYPE={}", SESSION_TYPE),
                        "XDG_CURRENT_DESKTOP=Athanor".to_string(),
                    ],
                };
                return match send_request(stream, &req)? {
                    Response::Success => Ok(Outcome::SignedIn),
                    Response::Error {
                        error_type,
                        description,
                    } => Err(refusal(error_type, &description, &pam_errors)),
                    Response::AuthMessage { .. } => {
                        Err(tr("The login service gave an unexpected answer."))
                    }
                };
            }
            Response::Error {
                error_type,
                description,
            } => return Err(refusal(error_type, &description, &pam_errors)),
        };
    }
    Err(tr("Too many authentication steps."))
}

/// What the person reads of greetd's refusal (doc_lock_and_prompts.md, "Errors"): PAM's
/// own error text where PAM supplied one, else "Wrong password". greetd's description names
/// a PAM function and constant (`pam_acct_mgmt: ACCT_EXPIRED`) that nobody can act on, so it
/// goes to the log only. A refusal of greetd's own, not PAM's, is no wrong password.
fn refusal(error_type: greetd_ipc::ErrorType, description: &str, pam_errors: &[String]) -> String {
    tracing::warn!(error = %description, "greetd refused the sign-in");
    match error_type {
        greetd_ipc::ErrorType::AuthError => match athanor_auth::refusal(pam_errors) {
            Refusal::WrongPassword => tr("Wrong password"),
            Refusal::Pam(text) => text,
        },
        greetd_ipc::ErrorType::Error => tr("The login service refused the sign-in."),
    }
}

/// greetd's socket, where greetd names it to its greeter.
pub fn greetd_socket() -> PathBuf {
    std::env::var_os("GREETD_SOCK").map_or_else(|| "/run/greetd.sock".into(), PathBuf::from)
}

/// What the person reads when no conversation with greetd can start.
pub fn unreachable() -> String {
    tr("The login service cannot be reached.")
}

/// Signs `username` in through the greetd at `greetd`, with the password typed on the card when
/// there is one. The name is sent as it is: the greeter looks no account up. It blocks its
/// thread for as long as greetd takes, so it needs one of its own ([`crate::bridge::sign_in`]).
pub async fn authenticate_interactive<C: Conversation>(
    greetd: &Path,
    stage: &Stage,
    username: &str,
    password: Option<&str>,
    person: &C,
) -> Result<Outcome, String> {
    if !greetd.exists() {
        std::thread::sleep(std::time::Duration::from_millis(500));
        return Err(unreachable());
    }

    let mut stream = UnixStream::connect(greetd).map_err(|e| e.to_string())?;
    converse(&mut stream, stage, username, password, person).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_longer_than_the_bound_is_refused_before_it_is_allocated() {
        let (mut ours, theirs) = UnixStream::pair().expect("a socket pair");
        // A peer announcing one byte more than the bound, and nothing after it. Its
        // write half is then closed so that a greeter without the bound fails at once
        // with UnexpectedEof instead of blocking: the assertion below is pinned to the
        // bound's own message, so that error cannot pass for a refusal.
        (&theirs)
            .write_all(&(MAX_REPLY_BYTES + 1).to_ne_bytes())
            .expect("the length prefix");
        theirs
            .shutdown(std::net::Shutdown::Write)
            .expect("the peer's write half closes");

        let err = send_request(
            &mut ours,
            &Request::CreateSession {
                username: "tester".to_string(),
            },
        )
        .expect_err("an oversized reply must be refused");
        assert!(err.contains("too large to read"), "{err}");
        // The body was never read, so the connection is closed rather than left out of
        // frame: the cancel that follows a failed sign-in must fail, not wait.
        assert!(
            ours.write_all(b"x").is_err(),
            "the connection stays open after an oversized reply"
        );
    }

    #[test]
    fn a_request_longer_than_the_buffer_is_refused_before_anything_is_sent() {
        let (mut ours, theirs) = UnixStream::pair().expect("a socket pair");
        let err = send_request(
            &mut ours,
            &Request::PostAuthMessageResponse {
                response: Some("x".repeat(REQUEST_BUFFER_BYTES)),
            },
        )
        .expect_err("an oversized request must be refused");
        assert!(err.contains("request larger than"), "{err}");

        drop(ours);
        let mut sent = Vec::new();
        (&theirs)
            .read_to_end(&mut sent)
            .expect("the peer reads to EOF");
        assert!(sent.is_empty(), "{} bytes reached the socket", sent.len());
    }

    /// The password typed on the card in the conversation tests.
    const PASSWORD: &str = "correct horse battery staple";

    /// Reads one length-prefixed greetd frame as JSON.
    fn read_frame(stream: &mut UnixStream) -> std::io::Result<serde_json::Value> {
        let mut len = [0u8; 4];
        stream.read_exact(&mut len)?;
        let mut frame = vec![0u8; u32::from_ne_bytes(len) as usize];
        stream.read_exact(&mut frame)?;
        serde_json::from_slice(&frame).map_err(std::io::Error::other)
    }

    /// A greetd on the far end of a Unix socket pair. For each reply of `script` it reads
    /// one request, keeps it, and writes the reply. Then it closes its write half, so that a
    /// greeter waiting on a reply the script does not hold fails instead of hanging, and
    /// reads whatever else the greeter sends until the greeter closes its end. Its thread
    /// returns every request, in order.
    fn fake_greetd(
        script: Vec<Response>,
    ) -> (UnixStream, std::thread::JoinHandle<Vec<serde_json::Value>>) {
        let (greeter, mut greetd) = UnixStream::pair().expect("a socket pair");
        let thread = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in script {
                requests.push(read_frame(&mut greetd).expect("a request from the greeter"));
                let frame = serde_json::to_vec(&reply).expect("a reply frame");
                greetd
                    .write_all(&(frame.len() as u32).to_ne_bytes())
                    .expect("the reply length");
                greetd.write_all(&frame).expect("the reply");
            }
            greetd
                .shutdown(std::net::Shutdown::Write)
                .expect("the fake greetd's write half closes");
            while let Ok(extra) = read_frame(&mut greetd) {
                requests.push(extra);
            }
            requests
        });
        (greeter, thread)
    }

    /// The person at the greeter, answering from a script and noting what was shown.
    #[derive(Default)]
    struct Person {
        answers: std::cell::RefCell<std::collections::VecDeque<&'static str>>,
        asked: std::cell::RefCell<Vec<Prompt>>,
        progress: std::cell::RefCell<Vec<String>>,
        infos: std::cell::RefCell<Vec<String>>,
        errors: std::cell::RefCell<Vec<String>>,
        /// The sign-ins', which this person leaves when PAM's text or question is `leaves_at`.
        stage: Stage,
        leaves_at: &'static str,
    }

    impl Person {
        fn reads(&self, text: &str) {
            if text == self.leaves_at {
                assert!(self.stage.leave(), "no session is starting yet");
            }
        }

        fn answering(answers: &[&'static str]) -> Self {
            Person {
                answers: std::cell::RefCell::new(answers.iter().copied().collect()),
                ..Person::default()
            }
        }
    }

    impl Conversation for Person {
        fn progress(&self, text: &str) {
            self.reads(text);
            self.progress.borrow_mut().push(text.to_string());
        }
        fn info(&self, text: &str) {
            self.reads(text);
            self.infos.borrow_mut().push(text.to_string());
        }
        fn error(&self, text: &str) {
            self.errors.borrow_mut().push(text.to_string());
        }
        fn ask(
            &self,
            prompt: Prompt,
        ) -> impl std::future::Future<Output = Option<Zeroizing<String>>> {
            let (Prompt::Secret(text) | Prompt::Visible(text)) = &prompt;
            self.reads(text);
            self.asked.borrow_mut().push(prompt);
            let answer = self.answers.borrow_mut().pop_front();
            std::future::ready(answer.map(|answer| Zeroizing::new(answer.to_string())))
        }
    }

    fn message(kind: AuthMessageType, text: &str) -> Response {
        Response::AuthMessage {
            auth_message_type: kind,
            auth_message: text.to_string(),
        }
    }

    fn auth_error(description: &str) -> Response {
        Response::Error {
            error_type: greetd_ipc::ErrorType::AuthError,
            description: description.to_string(),
        }
    }

    /// Plays one login from a card against the fake greetd: the result, and every request
    /// it received.
    fn login(
        script: Vec<Response>,
        person: &Person,
    ) -> (Result<Outcome, String>, Vec<serde_json::Value>) {
        logins(script, person, &[("tester", Some(PASSWORD))])
    }

    /// Plays `attempts` one after the other over one connection to the fake greetd, each a
    /// user name and the password typed on its card, if any: the last result, and every
    /// request the fake received.
    fn logins(
        script: Vec<Response>,
        person: &Person,
        attempts: &[(&str, Option<&str>)],
    ) -> (Result<Outcome, String>, Vec<serde_json::Value>) {
        let (mut greeter, greetd) = fake_greetd(script);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let mut result = Err("no attempt".to_string());
        for (username, password) in attempts {
            let stage = person.stage.clone();
            let login = converse(&mut greeter, &stage, username, *password, person);
            result = runtime.block_on(login);
        }
        drop(greeter);
        (result, greetd.join().expect("the fake greetd"))
    }

    /// The `response` of every PostAuthMessageResponse, in order.
    fn answers(requests: &[serde_json::Value]) -> Vec<Option<String>> {
        requests
            .iter()
            .filter(|request| request["type"] == "post_auth_message_response")
            .map(|request| request["response"].as_str().map(str::to_string))
            .collect()
    }

    /// How many requests carry the password anywhere.
    fn password_sent(requests: &[serde_json::Value]) -> usize {
        requests
            .iter()
            .filter(|request| request.to_string().contains(PASSWORD))
            .count()
    }

    #[test]
    fn info_and_error_messages_are_shown_and_answered_with_nothing() {
        let person = Person::default();
        let (result, requests) = login(
            vec![
                message(AuthMessageType::Info, "Last login: yesterday"),
                message(AuthMessageType::Error, "There were 2 failed login attempts"),
                message(AuthMessageType::Secret, "Password: "),
                Response::Success,
                Response::Success,
            ],
            &person,
        );
        assert_eq!(result, Ok(Outcome::SignedIn));
        assert_eq!(requests[0]["type"], "create_session");
        assert_eq!(requests[0]["username"], "tester");
        assert_eq!(
            answers(&requests),
            [None, None, Some(PASSWORD.to_string())],
            "Info and Error get no answer; only the password prompt gets the password"
        );
        assert_eq!(requests[4]["type"], "start_session");
        assert_eq!(
            requests[4]["cmd"],
            serde_json::json!(["/usr/bin/athanor-sulphur-session"]),
            "the one session the greeter offers (doc_session.md, SN14)"
        );
        assert_eq!(
            requests[4]["env"],
            serde_json::json!(["XDG_SESSION_TYPE=wayland", "XDG_CURRENT_DESKTOP=Athanor"])
        );
        assert_eq!(*person.infos.borrow(), ["Last login: yesterday"]);
        assert!(
            !person
                .progress
                .borrow()
                .iter()
                .any(|line| line.contains("Last login")),
            "PAM's messages are kept apart from the greeter's progress line"
        );
        assert_eq!(
            *person.errors.borrow(),
            ["There were 2 failed login attempts"]
        );
        assert!(person.asked.borrow().is_empty(), "nothing is asked twice");
    }

    #[test]
    fn a_visible_question_is_answered_from_the_person_never_with_the_password() {
        let person = Person::answering(&["493021"]);
        let (result, requests) = login(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                message(AuthMessageType::Visible, "Verification code: "),
                Response::Success,
                Response::Success,
            ],
            &person,
        );
        assert_eq!(result, Ok(Outcome::SignedIn));
        assert_eq!(
            answers(&requests),
            [Some(PASSWORD.to_string()), Some("493021".to_string())]
        );
        assert_eq!(
            *person.asked.borrow(),
            [Prompt::Visible("Verification code: ".to_string())]
        );
        assert_eq!(password_sent(&requests), 1);
    }

    #[test]
    fn a_visible_question_first_leaves_the_password_for_the_secret_one() {
        // A PAM stack that asks a one-time code before the password.
        let person = Person::answering(&["493021"]);
        let (result, requests) = login(
            vec![
                message(AuthMessageType::Visible, "Verification code: "),
                message(AuthMessageType::Secret, "Password: "),
                Response::Success,
                Response::Success,
            ],
            &person,
        );
        assert_eq!(result, Ok(Outcome::SignedIn));
        assert_eq!(
            answers(&requests),
            [Some("493021".to_string()), Some(PASSWORD.to_string())],
            "the code comes from the person, the password goes to the secret question"
        );
        assert_eq!(
            *person.asked.borrow(),
            [Prompt::Visible("Verification code: ".to_string())]
        );
        assert_eq!(password_sent(&requests), 1);
    }

    #[test]
    fn a_second_secret_question_is_asked_of_the_person_never_filled_with_the_password() {
        // A PAM stack that changes an expired password in the conversation asks the old
        // password, then the new one twice.
        let person = Person::answering(&["a new passphrase", "a new passphrase"]);
        let (result, requests) = login(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                message(AuthMessageType::Secret, "New password: "),
                message(AuthMessageType::Secret, "Retype new password: "),
                Response::Success,
                Response::Success,
            ],
            &person,
        );
        assert_eq!(result, Ok(Outcome::SignedIn));
        assert_eq!(
            answers(&requests),
            [
                Some(PASSWORD.to_string()),
                Some("a new passphrase".to_string()),
                Some("a new passphrase".to_string()),
            ]
        );
        assert_eq!(
            *person.asked.borrow(),
            [
                Prompt::Secret("New password: ".to_string()),
                Prompt::Secret("Retype new password: ".to_string()),
            ],
            "each further question is put in PAM's own words"
        );
        assert_eq!(password_sent(&requests), 1);
    }

    #[test]
    fn a_left_sign_in_never_starts_a_session() {
        // Left while greetd works on a step, or while the person answers: greetd's next answer,
        // whatever it is, is met with the cancel, and the card's password is posted only before
        // that. "" is a sign-in nobody leaves.
        let all = [
            "create_session",
            "post_auth_message_response",
            "post_auth_message_response",
            "post_auth_message_response",
            "post_auth_message_response",
        ];
        for (leaves_at, sent, passwords, last) in [
            ("", 5, 1, "start_session"),
            ("Welcome", 2, 0, "cancel_session"),
            ("Verification code: ", 2, 0, "cancel_session"),
            ("Checking your credentials…", 3, 0, "cancel_session"),
            ("Last login: yesterday", 5, 1, "cancel_session"),
        ] {
            let person = Person {
                leaves_at,
                ..Person::answering(&["493021"])
            };
            let mut script = vec![
                message(AuthMessageType::Info, "Welcome"),
                message(AuthMessageType::Visible, "Verification code: "),
                message(AuthMessageType::Secret, "Password: "),
                message(AuthMessageType::Info, "Last login: yesterday"),
                Response::Success,
                Response::Success,
            ];
            // One reply for each request and for the last.
            script.truncate(sent + 1);
            let (result, requests) = login(script, &person);
            let outcome = if leaves_at.is_empty() {
                Outcome::SignedIn
            } else {
                Outcome::Cancelled
            };
            assert_eq!(result, Ok(outcome), "left at {leaves_at:?}");
            let mut expected = all[..sent].to_vec();
            expected.push(last);
            assert_eq!(kinds(&requests), expected, "left at {leaves_at:?}");
            assert_eq!(password_sent(&requests), passwords, "left at {leaves_at:?}");
        }
    }

    #[test]
    fn an_empty_card_password_is_never_an_answer() {
        let person = Person::answering(&[PASSWORD]);
        let (result, requests) = logins(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                Response::Success,
                Response::Success,
            ],
            &person,
            &[("tester", Some(""))],
        );
        assert_eq!(result, Ok(Outcome::SignedIn));
        assert_eq!(answers(&requests), [Some(PASSWORD.to_string())]);
        assert_eq!(
            *person.asked.borrow(),
            [Prompt::Secret("Password: ".to_string())],
            "the person is asked instead"
        );
    }

    #[test]
    fn a_locked_account_is_reported_in_pams_words_and_gets_no_password() {
        // pam_faillock's preauth, without `silent`, says so and stops before the password.
        let locked = "The account is locked due to 5 failed logins. (10 minutes left to unlock)";
        let person = Person::default();
        let (result, requests) = login(
            vec![
                message(AuthMessageType::Error, locked),
                auth_error("authentication error: pam_authenticate: AUTH_ERR"),
            ],
            &person,
        );
        let reason = result.expect_err("a locked account does not sign in");
        assert_eq!(
            reason, locked,
            "PAM's text is the reason, greetd's code is not"
        );
        assert_eq!(*person.errors.borrow(), [locked]);
        assert_eq!(answers(&requests), [None]);
        assert_eq!(password_sent(&requests), 0);
    }

    #[test]
    fn an_expired_password_is_reported_in_pams_words() {
        // greetd 0.10.3 runs pam_acct_mgmt and no pam_chauthtok: pam_unix says the password
        // has expired, and greetd ends the attempt with NEW_AUTHTOK_REQD.
        let expired = "You are required to change your password immediately (password expired)";
        let person = Person::default();
        let (result, requests) = login(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                message(AuthMessageType::Error, expired),
                auth_error("authentication error: pam_acct_mgmt: NEW_AUTHTOK_REQD"),
            ],
            &person,
        );
        let reason = result.expect_err("an expired password does not sign in");
        assert_eq!(
            reason, expired,
            "PAM's text is the reason, greetd's code is not"
        );
        assert_eq!(*person.errors.borrow(), [expired]);
        assert_eq!(answers(&requests), [Some(PASSWORD.to_string()), None]);
        assert_eq!(password_sent(&requests), 1);
    }

    #[test]
    fn a_refusal_without_pams_words_is_a_wrong_password_and_never_greetds_code() {
        let person = Person::default();
        let (result, _) = login(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                auth_error("authentication error: pam_authenticate: AUTH_ERR"),
            ],
            &person,
        );
        assert_eq!(result, Err("Wrong password".to_string()));

        // Whichever PAM call refused, with no line of PAM's the reason is the same.
        let (result, _) = login(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                auth_error("authentication error: pam_acct_mgmt: ACCT_EXPIRED"),
            ],
            &person,
        );
        assert_eq!(result, Err("Wrong password".to_string()));

        // A refusal of greetd's own, at the start of the session, is no wrong password.
        let (result, _) = login(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                Response::Success,
                Response::Error {
                    error_type: greetd_ipc::ErrorType::Error,
                    description: "session_start: could not start the session".to_string(),
                },
            ],
            &person,
        );
        assert_eq!(
            result,
            Err("The login service refused the sign-in.".to_string())
        );
    }

    #[test]
    fn a_question_left_unanswered_cancels_the_session() {
        let person = Person::default();
        let (result, requests) = login(
            vec![
                message(AuthMessageType::Visible, "Verification code: "),
                Response::Success,
            ],
            &person,
        );
        assert_eq!(result, Ok(Outcome::Cancelled), "a cancel is not an error");
        assert_eq!(requests[1]["type"], "cancel_session");
        assert_eq!(password_sent(&requests), 0);
    }

    /// The type of every request, in order.
    fn kinds(requests: &[serde_json::Value]) -> Vec<&str> {
        requests
            .iter()
            .map(|request| request["type"].as_str().unwrap_or("?"))
            .collect()
    }

    #[test]
    fn the_session_is_created_for_the_selected_name() {
        let person = Person::default();
        let (result, requests) = logins(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                Response::Success,
                Response::Success,
            ],
            &person,
            &[("ada", Some(PASSWORD))],
        );
        assert_eq!(result, Ok(Outcome::SignedIn));
        assert_eq!(requests[0]["type"], "create_session");
        assert_eq!(requests[0]["username"], "ada");
    }

    #[test]
    fn leaving_a_card_cancels_its_session_before_the_next_is_created() {
        // Back to the list from ada's card while PAM asks for a code, then bea's card.
        let person = Person::answering(&[]);
        let (result, requests) = logins(
            vec![
                message(AuthMessageType::Visible, "Verification code: "),
                Response::Success,
                message(AuthMessageType::Secret, "Password: "),
                Response::Success,
                Response::Success,
            ],
            &person,
            &[("ada", Some(PASSWORD)), ("bea", Some(PASSWORD))],
        );
        assert_eq!(result, Ok(Outcome::SignedIn));
        assert_eq!(
            kinds(&requests),
            [
                "create_session",
                "cancel_session",
                "create_session",
                "post_auth_message_response",
                "start_session"
            ]
        );
        assert_eq!(requests[0]["username"], "ada");
        assert_eq!(requests[2]["username"], "bea");
    }

    #[test]
    fn a_failed_login_cancels_its_session_before_the_next_is_created() {
        // greetd 0.10 keeps a failed session under configuration until it is cancelled,
        // and refuses to create another while it is: ada's wrong password must not lock
        // bea out.
        let person = Person::default();
        let (result, requests) = logins(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                auth_error("authentication error: pam_authenticate: AUTH_ERR"),
                Response::Success,
                message(AuthMessageType::Secret, "Password: "),
                Response::Success,
                Response::Success,
            ],
            &person,
            &[("ada", Some("wrong")), ("bea", Some(PASSWORD))],
        );
        assert_eq!(result, Ok(Outcome::SignedIn));
        assert_eq!(
            kinds(&requests),
            [
                "create_session",
                "post_auth_message_response",
                "cancel_session",
                "create_session",
                "post_auth_message_response",
                "start_session"
            ]
        );
    }

    /// One "Other user" attempt with a wrong password: everything the greeter did.
    fn other_user(username: &str) -> (Result<Outcome, String>, Vec<serde_json::Value>, Person) {
        let person = Person::answering(&["wrong"]);
        let (result, requests) = logins(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                auth_error("authentication error: pam_authenticate: AUTH_ERR"),
            ],
            &person,
            &[(username, None)],
        );
        (result, requests, person)
    }

    #[test]
    fn other_user_does_the_same_for_a_name_with_and_without_an_account() {
        // The fake answers both alike, as greetd and PAM do (section 1): what the greeter
        // sends and shows must not differ either, apart from the name itself.
        let (present, mut present_requests, present_person) = other_user("ada");
        let (absent, mut absent_requests, absent_person) = other_user("nobody-here");
        assert_eq!(present_requests[0]["username"], "ada");
        assert_eq!(absent_requests[0]["username"], "nobody-here");
        for requests in [&mut present_requests, &mut absent_requests] {
            requests[0]["username"] = serde_json::Value::Null;
        }
        assert_eq!(present, absent);
        assert!(present.is_err());
        assert_eq!(present_requests, absent_requests);
        assert_eq!(
            *present_person.asked.borrow(),
            *absent_person.asked.borrow()
        );
        assert_eq!(
            *present_person.progress.borrow(),
            *absent_person.progress.borrow()
        );
        assert_eq!(
            *present_person.errors.borrow(),
            *absent_person.errors.borrow()
        );
        assert_eq!(
            *present_person.infos.borrow(),
            *absent_person.infos.borrow()
        );
        // With no card, PAM's first question is put to the person, in PAM's words.
        assert_eq!(
            *present_person.asked.borrow(),
            [Prompt::Secret("Password: ".to_string())]
        );
        assert_eq!(answers(&present_requests), [Some("wrong".to_string())]);
    }

    #[test]
    fn lockout_and_expiry_from_other_user_are_reported_in_pams_words() {
        let locked = "The account is locked due to 5 failed logins.";
        let person = Person::answering(&[]);
        let (result, requests) = logins(
            vec![
                message(AuthMessageType::Error, locked),
                auth_error("authentication error: pam_authenticate: AUTH_ERR"),
            ],
            &person,
            &[("ada", None)],
        );
        assert_eq!(result, Err(locked.to_string()));
        assert_eq!(*person.errors.borrow(), [locked]);
        assert!(
            person.asked.borrow().is_empty(),
            "no prompt after the lockout"
        );
        assert_eq!(answers(&requests), [None]);

        let expired =
            "You are required to change your password immediately (administrator enforced)";
        let person = Person::answering(&[PASSWORD]);
        let (result, requests) = logins(
            vec![
                message(AuthMessageType::Secret, "Password: "),
                message(AuthMessageType::Error, expired),
                auth_error("authentication error: pam_acct_mgmt: NEW_AUTHTOK_REQD"),
            ],
            &person,
            &[("ada", None)],
        );
        assert_eq!(result, Err(expired.to_string()));
        assert_eq!(*person.errors.borrow(), [expired]);
        assert_eq!(person.asked.borrow().len(), 1, "no further prompt");
        assert_eq!(answers(&requests), [Some(PASSWORD.to_string()), None]);
    }
}
