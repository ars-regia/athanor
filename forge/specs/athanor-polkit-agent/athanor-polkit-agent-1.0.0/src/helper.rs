//! The client of polkit's own helper, `polkit-agent-helper-1`, reached through
//! `/run/polkit/agent-helper.socket` (doc_lock_and_prompts.md, LP11; the plan of LP18 step 5,
//! sections 1 and 3.4).
//!
//! One attempt is one connection, opened when a dialog is shown for an identity. The agent
//! writes the identity's user name and a newline, then polkitd's cookie and a newline, and
//! nothing else before the helper speaks: polkit 128 reads both with `read_cookie`, one `fgets`
//! line each of at most 4096 bytes before its newline (`src/polkitagent/
//! polkitagenthelperprivate.c:63-80`). The socket then turns non-blocking, and the helper's lines
//! are read with `athanor-auth`'s line reader and parser, the one parser LP8 shares.
//!
//! A prompt waits for the user: [`Attempt::answer`] is the only path that writes an answer, and
//! it refuses, before anything is written, an answer over [`MAX_ANSWER`] bytes or one that holds
//! a newline or a NUL, since the helper reads each answer raw with `fgets` and would truncate or
//! split it (D33, the plan's T9). The answer is copied once from the field's borrow into a
//! [`Secret`], written, and the `Secret` is cleared whether or not the write succeeded.
//!
//! The helper, not the agent, reports the result: after PAM it sends
//! `AuthenticationAgentResponse2` to polkitd, and only then prints `SUCCESS` (polkit 128,
//! `src/polkitagent/polkitagenthelper-pam.c:291-308`); polkitd grants on that report alone. So an
//! exact `SUCCESS`, before or after an answer, ends the attempt as [`Outcome::Completed`], which
//! the agent answers `BeginAuthentication` with; it grants nothing. A `SUCCESS` before any prompt
//! is a valid end: a fingerprint, a smart card or a `sufficient` module asks for no password.
//! `FAILURE` is [`Outcome::Failed`]. A malformed or over-long line, `UNAVAILABLE` (which
//! `athanor-unlockd` sends and polkit's helper never does), a second prompt before the answer,
//! more than [`MAX_LINES`] lines and an end of stream end it as [`Outcome::Broken`], which the
//! dialog answers with "try again" (LP10). The caller owns the deadline, and dropping an attempt
//! closes its connection: before any answer, polkit's patched helper then ends uncounted (`Patch1`
//! of `forge/specs/polkit/polkit.spec`).

use std::io::{self, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;

use athanor_auth::{parse, write_answer, Line, LineReader, Secret, TransactError};

use crate::queue::Cookie;

/// polkit's helper socket, started by `polkit-agent-helper.socket` (LP11).
pub const SOCKET: &str = "/run/polkit/agent-helper.socket";

/// The longest answer, in bytes, its newline excluded (D33). The helper reads an answer with
/// `fgets` into `char buf[PAM_MAX_RESP_SIZE]` (polkit 128, `polkitagenthelper-pam.c:329, 354`),
/// which keeps at most 511 bytes and the NUL: 510 bytes and the newline. `PAM_MAX_RESP_SIZE` is
/// 512 in Linux-PAM's `security/_pam_types.h:248`, read in pam-devel-1.7.2-4.fc45 of the shell
/// rig's build image on 2026-12-03, the Fedora package the forge's polkit takes as
/// `BuildRequires: pam-devel`.
pub const MAX_ANSWER: usize = 510;

/// The longest user or cookie line, its newline excluded: polkit 128's `POLKIT_AGENT_MAX_COOKIE`
/// (`polkitagenthelperprivate.c:63`). `read_cookie` reads each line with `fgets` into
/// `char buf[POLKIT_AGENT_MAX_COOKIE + 2]` (`:64`), which keeps 4097 bytes and the NUL: 4096 bytes
/// and the newline; a longer line has no newline in the buffer and is refused (`:76-80`). It is the queue's bound of a cookie too
/// (`queue::MAX_TEXT_BYTES`).
pub const MAX_HANDSHAKE_LINE: usize = 4096;

/// The lines an attempt reads at most, as the lock's (`athanor-lock`'s `unlock.rs`): a PAM stack
/// sends a few prompts and messages and a verdict; a helper that streams more is broken, and
/// would otherwise hold the main thread and the dialog's lists without bound. The verdict counts
/// as a line: a `SUCCESS` or `FAILURE` that comes after the 64th line ends the attempt as
/// [`Outcome::Broken`], not as its verdict.
pub const MAX_LINES: u32 = 64;

/// What one read of the helper brought.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// PAM_PROMPT_ECHO_OFF: the trusted field answers it through [`Attempt::answer`].
    SecretPrompt(String),
    /// PAM_PROMPT_ECHO_ON: a visible field answers it through [`Attempt::answer`].
    VisiblePrompt(String),
    /// PAM_ERROR_MSG, PAM's text as the helper sent it, for the screen to make safe to show.
    Error(String),
    /// PAM_TEXT_INFO, the fingerprint state among others.
    Info(String),
    /// The end of the attempt; the caller drops it.
    Ended(Outcome),
}

/// How an attempt ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The helper printed `SUCCESS` after reporting to polkitd itself. The request completes;
    /// polkitd, not the agent, decides on the helper's report.
    Completed,
    /// The helper printed `FAILURE`.
    Failed,
    /// Not the helper this agent knows, or no verdict: "try again".
    Broken,
}

/// Why [`Attempt::answer`] wrote nothing, or what its write did. It never holds the answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerError {
    /// No prompt waits for an answer.
    NotAsked,
    /// Over [`MAX_ANSWER`] bytes: the dialog says the password is too long. The prompt still
    /// waits.
    TooLong,
    /// A newline or a NUL: the dialog says the password is not accepted. The prompt still waits.
    NotAccepted,
    /// The write failed, perhaps after part of the answer went: the attempt is over as
    /// [`Outcome::Broken`], and the caller ends it.
    Write(io::ErrorKind),
    /// The attempt has already ended, with the outcome its `step` returns.
    Ended,
}

/// One conversation with polkit's helper.
pub struct Attempt {
    stream: UnixStream,
    reader: LineReader,
    /// The one buffer an answer is copied into, cleared after each write.
    reply: Secret,
    lines: u32,
    /// A prompt waits for its answer.
    asked: bool,
    /// How the attempt ended: every later `step` returns it, and `answer` writes nothing.
    ended: Option<Outcome>,
}

impl Attempt {
    /// Connects to the helper's socket at `path`, [`SOCKET`] outside the tests, for `user` with
    /// `cookie`.
    pub fn connect(path: &Path, user: &str, cookie: &Cookie) -> io::Result<Attempt> {
        Attempt::over(UnixStream::connect(path)?, user, cookie)
    }

    /// Starts the attempt on `stream`, connected to the helper: writes the user and cookie lines,
    /// then turns the socket non-blocking. A user or cookie that is empty, over
    /// [`MAX_HANDSHAKE_LINE`] bytes, or holds a newline or a NUL is refused with nothing written:
    /// the helper would split it, and take its tail as the first answer.
    pub fn over(mut stream: UnixStream, user: &str, cookie: &Cookie) -> io::Result<Attempt> {
        let (user, cookie) = (user.as_bytes(), cookie.as_str().as_bytes());
        if !handshake_line(user) || !handshake_line(cookie) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the user or the cookie is not one line polkit's helper reads whole",
            ));
        }
        // Still blocking: a few kilobytes go whole into a socket that holds nothing yet. Each part
        // is its own write, so no buffer of the agent's holds the cookie twice.
        stream.write_all(user)?;
        stream.write_all(b"\n")?;
        stream.write_all(cookie)?;
        stream.write_all(b"\n")?;
        stream.set_nonblocking(true)?;
        Ok(Attempt {
            stream,
            reader: LineReader::new(),
            reply: Secret::new(),
            lines: 0,
            asked: false,
            ended: None,
        })
    }

    /// Reads the helper's next line. `None` is a read that would block; [`Event::Ended`] is the
    /// end of the attempt, returned again by every later call.
    pub fn step(&mut self) -> Option<Event> {
        if let Some(outcome) = self.ended {
            return Some(Event::Ended(outcome));
        }
        let event = self.read();
        if let Some(Event::Ended(outcome)) = event {
            self.ended = Some(outcome);
        }
        event
    }

    fn read(&mut self) -> Option<Event> {
        let line = match self.reader.read(&mut self.stream) {
            Ok(Some(line)) => parse(line),
            Ok(None) => return None,
            Err(_) => return Some(Event::Ended(Outcome::Broken)),
        };
        self.lines = self.lines.saturating_add(1);
        if self.lines > MAX_LINES {
            return Some(Event::Ended(Outcome::Broken));
        }
        Some(match line {
            Ok(Line::Success) => Event::Ended(Outcome::Completed),
            Ok(Line::Failure) => Event::Ended(Outcome::Failed),
            Ok(Line::Error(text)) => Event::Error(text),
            Ok(Line::Info(text)) => Event::Info(text),
            Ok(Line::PromptSecret(text)) if !self.asked => {
                self.asked = true;
                Event::SecretPrompt(text)
            }
            Ok(Line::PromptVisible(text)) if !self.asked => {
                self.asked = true;
                Event::VisiblePrompt(text)
            }
            // The helper waits in `fgets` after a prompt, so a second one before the answer is not
            // polkit's helper; neither is `UNAVAILABLE`, nor a line the parser refuses.
            Ok(Line::PromptSecret(_) | Line::PromptVisible(_) | Line::Unavailable) | Err(_) => {
                Event::Ended(Outcome::Broken)
            }
        })
    }

    /// Answers the waiting prompt with `text`, the field's borrow. Nothing is written unless a
    /// prompt waits and `text` is at most [`MAX_ANSWER`] bytes with no newline and no NUL. The
    /// answer and its newline go as two writes, and the `Secret` is cleared after them whether
    /// they succeeded or not.
    pub fn answer(&mut self, text: &str) -> Result<(), AnswerError> {
        if self.ended.is_some() {
            return Err(AnswerError::Ended);
        }
        if !self.asked {
            return Err(AnswerError::NotAsked);
        }
        let bytes = text.as_bytes();
        if bytes.len() > MAX_ANSWER {
            return Err(AnswerError::TooLong);
        }
        if bytes.iter().any(|&b| b == b'\n' || b == 0) {
            return Err(AnswerError::NotAccepted);
        }
        self.asked = false;
        let sent = send(&mut self.stream, &mut self.reply, bytes);
        self.reply.clear();
        if sent.is_err() {
            // A non-blocking write can fail after part of the answer went: the helper may hold a
            // partial line, so nothing more is written or read on this connection.
            self.ended = Some(Outcome::Broken);
        }
        sent
    }
}

/// The connection's descriptor, for the main loop to poll it for the helper's lines (the
/// agent's `source.rs`); every byte the agent sends still goes through [`Attempt::answer`].
impl AsFd for Attempt {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stream.as_fd()
    }
}

/// Copies `bytes` into `reply` and writes it with its newline.
fn send(stream: &mut UnixStream, reply: &mut Secret, bytes: &[u8]) -> Result<(), AnswerError> {
    reply.clear();
    for &b in bytes {
        // Within MAX_ANSWER, far below the Secret's own bound.
        reply.try_push(b).map_err(|_| AnswerError::TooLong)?;
    }
    write_answer(stream, reply).map_err(|err| match err {
        TransactError::Write(err) => AnswerError::Write(err.kind()),
        _ => AnswerError::Write(io::ErrorKind::InvalidInput),
    })
}

/// One line of the handshake that polkit's helper reads whole and unsplit.
fn handshake_line(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes.len() <= MAX_HANDSHAKE_LINE
        && !bytes.iter().any(|&b| b == b'\n' || b == 0)
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::net::Shutdown;

    use super::*;

    const PROMPT: &[u8] = b"PAM_PROMPT_ECHO_OFF Password: \n";
    const HANDSHAKE: &[u8] = b"ada\nc00k1e\n";

    /// An attempt for `ada` on one end of a socket pair; the other end plays the helper.
    fn attempt() -> (Attempt, UnixStream) {
        let (client, helper) = UnixStream::pair().expect("socket pair");
        let cookie = Cookie::new("c00k1e".to_owned());
        (
            Attempt::over(client, "ada", &cookie).expect("attempt"),
            helper,
        )
    }

    /// Everything the agent wrote, once it is gone.
    fn written(attempt: Attempt, mut helper: UnixStream) -> Vec<u8> {
        drop(attempt);
        helper.shutdown(Shutdown::Write).expect("shutdown");
        let mut sent = Vec::new();
        helper.read_to_end(&mut sent).expect("what the agent wrote");
        sent
    }

    /// Steps until the attempt would block or ends, with every event.
    fn events(attempt: &mut Attempt) -> Vec<Event> {
        let mut events = Vec::new();
        while let Some(event) = attempt.step() {
            let ended = matches!(event, Event::Ended(_));
            events.push(event);
            if ended {
                break;
            }
        }
        events
    }

    fn handshake_and(answer: &[u8]) -> Vec<u8> {
        [HANDSHAKE, answer].concat()
    }

    #[test]
    fn the_handshake_is_the_user_line_then_the_cookie_line_and_nothing_else() {
        let (mut attempt, helper) = attempt();
        assert_eq!(attempt.step(), None, "nothing to read yet");
        assert_eq!(written(attempt, helper), HANDSHAKE);
    }

    #[test]
    fn a_user_or_cookie_the_helper_would_split_is_refused_with_nothing_written() {
        let long = "c".repeat(MAX_HANDSHAKE_LINE + 1);
        for (user, cookie) in [
            ("", "c00k1e"),
            ("ada", ""),
            ("ada\nroot", "c00k1e"),
            ("ada", "c00k1e\nhunter2"),
            ("ad\0a", "c00k1e"),
            ("ada", "c00k1e\0"),
            ("ada", long.as_str()),
        ] {
            let (client, helper) = UnixStream::pair().expect("socket pair");
            let refused = Attempt::over(client, user, &Cookie::new(cookie.to_owned()));
            assert!(
                matches!(&refused, Err(err) if err.kind() == io::ErrorKind::InvalidInput),
                "{user:?} {}",
                cookie.len()
            );
            drop(refused);
            let mut helper = helper;
            let mut sent = Vec::new();
            helper.read_to_end(&mut sent).expect("closed");
            assert!(sent.is_empty(), "{user:?}");
        }
        let (client, helper) = UnixStream::pair().expect("socket pair");
        let cookie = Cookie::new("c".repeat(MAX_HANDSHAKE_LINE));
        let attempt = Attempt::over(client, "ada", &cookie).expect("a cookie at the bound");
        assert_eq!(
            written(attempt, helper).len(),
            "ada\n".len() + MAX_HANDSHAKE_LINE + 1
        );
    }

    #[test]
    fn the_password_answers_the_prompt_and_success_completes() {
        let (mut attempt, mut helper) = attempt();
        helper.write_all(PROMPT).expect("prompt");
        assert_eq!(
            events(&mut attempt),
            [Event::SecretPrompt("Password: ".into())]
        );
        attempt.answer("hunter2").expect("written");
        assert!(attempt.reply.is_empty(), "cleared after the write");
        helper
            .write_all(b"PAM_TEXT_INFO Welcome\nSUCCESS\n")
            .expect("verdict");
        assert_eq!(
            events(&mut attempt),
            [
                Event::Info("Welcome".into()),
                Event::Ended(Outcome::Completed)
            ]
        );
        assert_eq!(written(attempt, helper), handshake_and(b"hunter2\n"));
    }

    #[test]
    fn success_with_no_prompt_completes_with_nothing_written() {
        let (mut attempt, mut helper) = attempt();
        helper.write_all(b"SUCCESS\n").expect("verdict");
        assert_eq!(events(&mut attempt), [Event::Ended(Outcome::Completed)]);
        assert_eq!(attempt.answer("hunter2"), Err(AnswerError::Ended));
        assert_eq!(written(attempt, helper), HANDSHAKE);
    }

    #[test]
    fn failure_fails_with_pams_text() {
        let (mut attempt, mut helper) = attempt();
        helper.write_all(PROMPT).expect("prompt");
        events(&mut attempt);
        attempt.answer("wrong").expect("written");
        helper
            .write_all(b"PAM_ERROR_MSG Authentication failure\nFAILURE\n")
            .expect("verdict");
        assert_eq!(
            events(&mut attempt),
            [
                Event::Error("Authentication failure".into()),
                Event::Ended(Outcome::Failed)
            ]
        );
    }

    #[test]
    fn a_visible_prompt_is_answered_too_and_each_prompt_once() {
        let (mut attempt, mut helper) = attempt();
        helper.write_all(PROMPT).expect("prompt");
        events(&mut attempt);
        attempt.answer("hunter2").expect("written");
        assert_eq!(attempt.answer("again"), Err(AnswerError::NotAsked));
        helper
            .write_all(b"PAM_PROMPT_ECHO_ON One-time code: \n")
            .expect("prompt");
        assert_eq!(
            events(&mut attempt),
            [Event::VisiblePrompt("One-time code: ".into())]
        );
        attempt.answer("123456").expect("written");
        assert_eq!(
            written(attempt, helper),
            handshake_and(b"hunter2\n123456\n")
        );
    }

    #[test]
    fn an_answer_of_510_bytes_is_written_and_511_is_refused_with_nothing_written() {
        let (mut attempt, mut helper) = attempt();
        helper.write_all(PROMPT).expect("prompt");
        events(&mut attempt);
        let long = "a".repeat(MAX_ANSWER + 1);
        assert_eq!(attempt.answer(&long), Err(AnswerError::TooLong));
        let at_bound = "a".repeat(MAX_ANSWER);
        attempt.answer(&at_bound).expect("the prompt still waits");
        let mut want = at_bound.into_bytes();
        want.push(b'\n');
        assert_eq!(written(attempt, helper), handshake_and(&want));
    }

    #[test]
    fn an_answer_with_a_newline_or_a_nul_is_refused() {
        let (mut attempt, mut helper) = attempt();
        helper.write_all(PROMPT).expect("prompt");
        events(&mut attempt);
        for text in ["hunter2\nroot", "hunter2\n", "\n", "hun\0ter2", "\0"] {
            assert_eq!(
                attempt.answer(text),
                Err(AnswerError::NotAccepted),
                "{text:?}"
            );
        }
        assert_eq!(written(attempt, helper), HANDSHAKE);
    }

    /// The plan's check of P3: every length around the bounds goes through the one writer, and
    /// only a length within MAX_ANSWER reaches the helper.
    #[test]
    fn every_boundary_length_is_written_only_within_the_bound() {
        let lengths = (0..=MAX_ANSWER + 2).chain([1023, 1024, 4094, 4095, 4096, 4097, 8192]);
        for len in lengths {
            let (mut attempt, mut helper) = attempt();
            helper.write_all(PROMPT).expect("prompt");
            events(&mut attempt);
            let text = "a".repeat(len);
            let answered = attempt.answer(&text);
            let mut want = HANDSHAKE.to_vec();
            if len <= MAX_ANSWER {
                assert_eq!(answered, Ok(()), "{len}");
                want.extend_from_slice(text.as_bytes());
                want.push(b'\n');
            } else {
                assert_eq!(answered, Err(AnswerError::TooLong), "{len}");
            }
            assert_eq!(written(attempt, helper), want, "{len}");
        }
    }

    /// The other half of that check: no code of this module but `send` writes an answer, and no
    /// code writes to the helper but the handshake and `send`. A new writer fails here until it
    /// goes through `answer`'s bound.
    #[test]
    fn only_the_bounded_path_writes_to_the_helper() {
        let source = include_str!("helper.rs");
        let code = source
            .split("#[cfg(test)]")
            .next()
            .expect("the module's code");
        assert_eq!(code.matches("write_answer(").count(), 1);
        assert_eq!(
            code.matches("send(").count(),
            2,
            "its definition and answer's call"
        );
        assert_eq!(
            code.matches("write_all(").count(),
            4,
            "the handshake's four writes"
        );
        for writer in [
            ".write(",
            "write_vectored(",
            "write!(",
            "writeln!(",
            "write_fmt(",
            "libc::",
            // `nix::` alone would match `std::os::unix::`.
            "use nix",
            "nix::sys",
            "nix::unistd",
            ".send(",
            "send_to(",
            "sendmsg(",
            "sendto(",
            "::write(",
            "::send(",
        ] {
            assert!(!code.contains(writer), "{writer}");
        }
    }

    #[test]
    fn the_secret_is_cleared_after_a_failed_write() {
        let (mut attempt, mut helper) = attempt();
        helper.write_all(PROMPT).expect("prompt");
        events(&mut attempt);
        drop(helper);
        let failed = attempt.answer("hunter2");
        assert!(matches!(failed, Err(AnswerError::Write(_))), "{failed:?}");
        assert!(attempt.reply.is_empty());
        assert!(attempt.reply.as_bytes().is_empty());
    }

    #[test]
    fn a_failed_write_ends_the_attempt_for_good() {
        let (mut attempt, mut helper) = attempt();
        helper.write_all(PROMPT).expect("prompt");
        events(&mut attempt);
        drop(helper);
        assert!(matches!(
            attempt.answer("hunter2"),
            Err(AnswerError::Write(_))
        ));
        for _ in 0..2 {
            assert_eq!(attempt.step(), Some(Event::Ended(Outcome::Broken)));
            assert_eq!(attempt.answer("hunter2"), Err(AnswerError::Ended));
        }
    }

    #[test]
    fn an_ended_attempt_keeps_its_outcome_and_writes_nothing() {
        let (mut attempt, mut helper) = attempt();
        helper
            .write_all(b"SUCCESS\nPAM_PROMPT_ECHO_OFF Password: \n")
            .expect("lines");
        assert_eq!(events(&mut attempt), [Event::Ended(Outcome::Completed)]);
        assert_eq!(attempt.step(), Some(Event::Ended(Outcome::Completed)));
        assert_eq!(attempt.answer("hunter2"), Err(AnswerError::Ended));
        // The prompt stays unread, so a close would reset the connection: read while it is open.
        let mut sent = vec![0; HANDSHAKE.len()];
        helper.read_exact(&mut sent).expect("the handshake");
        assert_eq!(sent, HANDSHAKE);
        helper.set_nonblocking(true).expect("non-blocking");
        let more = helper.read(&mut [0; 1]);
        assert!(
            matches!(&more, Err(err) if err.kind() == io::ErrorKind::WouldBlock),
            "{more:?}"
        );
    }

    #[test]
    fn a_malformed_line_breaks_the_attempt() {
        for stream in [
            &b"GARBAGE\n"[..],
            b"UNAVAILABLE\n",
            b"PAM_TEXT_INFO an octal escape past a byte \\400\n",
            b"PAM_TEXT_INFO a trailing backslash \\\n",
            b"success\n",
            b"SUCCESS \n",
            b"PAM_TEXT_INFO nul\0\n",
        ] {
            let (mut attempt, mut helper) = attempt();
            helper.write_all(stream).expect("line");
            assert_eq!(
                events(&mut attempt),
                [Event::Ended(Outcome::Broken)],
                "{stream:?}"
            );
        }
    }

    #[test]
    fn a_second_prompt_before_the_answer_breaks_the_attempt() {
        let (mut attempt, mut helper) = attempt();
        helper.write_all(PROMPT).expect("prompt");
        helper.write_all(PROMPT).expect("second prompt");
        assert_eq!(
            events(&mut attempt),
            [
                Event::SecretPrompt("Password: ".into()),
                Event::Ended(Outcome::Broken)
            ]
        );
    }

    #[test]
    fn an_over_long_line_breaks_the_attempt() {
        let (mut attempt, mut helper) = attempt();
        let mut line = b"PAM_TEXT_INFO ".to_vec();
        line.resize(athanor_auth::MAX_LINE, b'a');
        line.push(b'\n');
        helper.write_all(&line).expect("line");
        assert_eq!(events(&mut attempt), [Event::Ended(Outcome::Broken)]);
    }

    #[test]
    fn an_end_of_stream_breaks_the_attempt() {
        let (mut attempt, mut helper) = attempt();
        helper.write_all(PROMPT).expect("prompt");
        helper.write_all(b"PAM_TEXT_INFO half a li").expect("text");
        drop(helper);
        assert_eq!(
            events(&mut attempt),
            [
                Event::SecretPrompt("Password: ".into()),
                Event::Ended(Outcome::Broken)
            ]
        );
    }

    #[test]
    fn a_helper_that_never_stops_talking_breaks_the_attempt() {
        let (mut attempt, mut helper) = attempt();
        for _ in 0..MAX_LINES + 10 {
            helper.write_all(b"PAM_TEXT_INFO x\n").expect("text");
        }
        let events = events(&mut attempt);
        assert_eq!(events.len(), MAX_LINES as usize + 1);
        assert_eq!(events.last(), Some(&Event::Ended(Outcome::Broken)));
    }

    #[test]
    fn a_verdict_on_the_last_line_allowed_is_read() {
        let (mut attempt, mut helper) = attempt();
        for _ in 0..MAX_LINES - 1 {
            helper.write_all(b"PAM_TEXT_INFO x\n").expect("text");
        }
        helper.write_all(b"SUCCESS\n").expect("verdict");
        assert_eq!(
            events(&mut attempt).last(),
            Some(&Event::Ended(Outcome::Completed))
        );
    }
}
