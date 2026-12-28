//! The pairing prompt while the bar does not run (doc_osd.md OD20): what the surface draws for
//! a prompt athanor-sessiond asks, and the relay between athanor-services' prompt surface,
//! which admits athanor-sessiond before anything is drawn (doc_session_daemons.md SD24), and the
//! overlay's surfaces. No Sal or Wayland type: the view goes out to the surface, the person's
//! answer comes back with the prompt's id.

use athanor_services::agents::{Kind, Prompt, Request};
use tokio::sync::{mpsc, oneshot, watch};

use crate::i18n::{tr, tr_with};

/// What the surface draws for a prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingView {
    /// athanor-sessiond's id of the prompt, which the answer names.
    pub id: u32,
    /// The question or the title, also the name of the `alert-dialog` (OD20).
    pub question: String,
    /// The six digits to compare, or the code to type on the device.
    pub code: Option<String>,
    /// What the person checks or does on the device.
    pub note: Option<String>,
    /// "Pair"; `None` for a code to type, which only Cancel answers.
    pub confirm: Option<String>,
    /// "Cancel", which answers no.
    pub cancel: String,
}

/// The view of `prompt`, as the bar's Bluetooth page words it.
pub fn view(prompt: &Prompt) -> PairingView {
    let device = prompt.device.as_str();
    let (question, note, confirm) = match prompt.kind {
        Kind::Pair => (tr_with("Pair with {device}?", "device", device), None, true),
        Kind::ConfirmPasskey => (
            tr_with("Pair with {device}?", "device", device),
            Some(tr_with(
                "Pair only if {device} shows the same number.",
                "device",
                device,
            )),
            true,
        ),
        Kind::DisplayCode => (
            tr_with("Pairing with {device}", "device", device),
            Some(tr_with(
                "Type this code on {device}, then press Enter there.",
                "device",
                device,
            )),
            false,
        ),
    };
    PairingView {
        id: prompt.id,
        question,
        code: (!prompt.code.is_empty()).then(|| prompt.code.clone()),
        note,
        confirm: confirm.then(|| tr("Pair")),
        cancel: tr("Cancel"),
    }
}

/// Hands each prompt of `requests` to the surface through `views`, wrapped by `wrap` (`None`
/// closes it), and each answer of `answers` back to athanor-sessiond, one prompt at a time: a
/// prompt asked while another is open is answered no. The requests wait while `answered` is false,
/// the compositor's answer still to come; without an output they do not, and the surface answers
/// no. An answer that names another prompt than the open one came late and is dropped. Ends when
/// a channel closes; the open prompt's answer is then dropped, which athanor-sessiond takes as a
/// no.
pub async fn relay<T>(
    mut requests: mpsc::Receiver<Request>,
    mut answers: mpsc::Receiver<(u32, bool)>,
    mut answered: watch::Receiver<bool>,
    views: mpsc::Sender<T>,
    wrap: fn(Option<PairingView>) -> T,
) {
    let mut open: Option<(u32, oneshot::Sender<bool>)> = None;
    loop {
        let shows = *answered.borrow_and_update();
        tokio::select! {
            changed = answered.changed() => if changed.is_err() {
                break;
            },
            request = requests.recv(), if shows => match request {
                Some(Request::Ask(prompt, reply)) => {
                    if open.is_some() {
                        // athanor-sessiond has already stopped waiting when a send fails.
                        reply.send(false).ok();
                        continue;
                    }
                    if views.send(wrap(Some(view(&prompt)))).await.is_err() {
                        return;
                    }
                    open = Some((prompt.id, reply));
                }
                // athanor-osd draws prompts only: a failure with none open shows nothing.
                Some(Request::Withdraw(id, _)) => {
                    if open.as_ref().is_some_and(|(shown, _)| *shown == id) {
                        open = None;
                        if views.send(wrap(None)).await.is_err() {
                            return;
                        }
                    }
                }
                None => break,
            },
            answer = answers.recv() => match answer {
                Some((id, yes)) => {
                    if !open.as_ref().is_some_and(|(shown, _)| *shown == id) {
                        continue;
                    }
                    if let Some((_, reply)) = open.take() {
                        reply.send(yes).ok();
                    }
                    if views.send(wrap(None)).await.is_err() {
                        return;
                    }
                }
                None => break,
            },
        }
    }
    if open.is_some() {
        // The surface may have gone with the channel: nothing left to close then.
        views.send(wrap(None)).await.ok();
    }
}

#[cfg(test)]
mod tests {
    use athanor_services::agents::Reason;

    use super::*;

    fn prompt(id: u32, kind: Kind, code: &str) -> Prompt {
        Prompt {
            id,
            kind,
            device: "Phone".to_owned(),
            code: code.to_owned(),
        }
    }

    #[test]
    fn each_kind_draws_its_question_code_and_buttons() {
        let asked = view(&prompt(1, Kind::Pair, ""));
        assert_eq!(asked.question, "Pair with Phone?");
        assert_eq!((asked.code, asked.note), (None, None));
        assert_eq!(asked.confirm.as_deref(), Some("Pair"));
        let digits = view(&prompt(2, Kind::ConfirmPasskey, "123456"));
        assert_eq!(digits.code.as_deref(), Some("123456"));
        assert!(digits.note.is_some() && digits.confirm.is_some());
        let typed = view(&prompt(3, Kind::DisplayCode, "000042"));
        assert_eq!(typed.question, "Pairing with Phone");
        assert_eq!(typed.confirm, None, "only Cancel answers a code to type");
    }

    struct Relay {
        requests: mpsc::Sender<Request>,
        answers: mpsc::Sender<(u32, bool)>,
        answered: watch::Sender<bool>,
        views: mpsc::Receiver<Option<PairingView>>,
    }

    fn relayed(answered: bool) -> Relay {
        let (requests, request_rx) = mpsc::channel(4);
        let (answers, answer_rx) = mpsc::channel(4);
        let (views, view_rx) = mpsc::channel(4);
        let (answered, answered_rx) = watch::channel(answered);
        tokio::spawn(relay(request_rx, answer_rx, answered_rx, views, |view| {
            view
        }));
        Relay {
            requests,
            answers,
            answered,
            views: view_rx,
        }
    }

    async fn ask(relay: &Relay, id: u32) -> oneshot::Receiver<bool> {
        let (reply, answer) = oneshot::channel();
        let asked = Request::Ask(prompt(id, Kind::ConfirmPasskey, "123456"), reply);
        relay.requests.send(asked).await.unwrap();
        answer
    }

    #[tokio::test]
    async fn a_prompt_waits_until_the_surface_can_show_it() {
        let mut relay = relayed(false);
        let mut first = ask(&relay, 1).await;
        let mut second = ask(&relay, 2).await;
        tokio::task::yield_now().await;
        assert!(relay.views.try_recv().is_err(), "nothing to show it on");
        for answer in [&mut first, &mut second] {
            assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        }
        relay.answered.send(true).unwrap();
        assert_eq!(relay.views.recv().await.unwrap().unwrap().id, 1);
        relay.answers.send((1, true)).await.unwrap();
        assert_eq!(first.await, Ok(true));
    }

    /// The first output came after the program was ready: the compositor is asked again.
    #[tokio::test]
    async fn a_prompt_waits_while_the_compositor_is_asked_again() {
        let mut relay = relayed(true);
        tokio::task::yield_now().await;
        relay.answered.send(false).unwrap();
        tokio::task::yield_now().await;
        let _answer = ask(&relay, 1).await;
        tokio::task::yield_now().await;
        assert!(relay.views.try_recv().is_err(), "no answer yet");
        relay.answered.send(true).unwrap();
        assert_eq!(relay.views.recv().await.unwrap().unwrap().id, 1);
    }

    #[tokio::test]
    async fn an_answer_goes_back_and_closes_the_prompt() {
        let mut relay = relayed(true);
        let answer = ask(&relay, 4).await;
        assert_eq!(relay.views.recv().await.unwrap().unwrap().id, 4);
        relay.answers.send((4, true)).await.unwrap();
        assert_eq!(answer.await, Ok(true));
        assert_eq!(relay.views.recv().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_second_prompt_is_answered_no_and_a_late_answer_is_dropped() {
        let mut relay = relayed(true);
        let first = ask(&relay, 1).await;
        assert!(relay.views.recv().await.unwrap().is_some());
        let second = ask(&relay, 2).await;
        assert_eq!(second.await, Ok(false));
        relay.answers.send((2, true)).await.unwrap();
        relay
            .requests
            .send(Request::Withdraw(1, Reason::Failed))
            .await
            .unwrap();
        assert_eq!(relay.views.recv().await.unwrap(), None);
        assert!(first.await.is_err(), "withdrawn: dropped, a no");
    }

    #[tokio::test]
    async fn a_withdrawal_of_another_prompt_leaves_the_open_one() {
        let mut relay = relayed(true);
        let mut answer = ask(&relay, 7).await;
        assert!(relay.views.recv().await.unwrap().is_some());
        relay
            .requests
            .send(Request::Withdraw(6, Reason::Cancelled))
            .await
            .unwrap();
        relay.answers.send((7, false)).await.unwrap();
        assert_eq!(relay.views.recv().await.unwrap(), None);
        assert_eq!(answer.try_recv(), Ok(false));
    }
}
