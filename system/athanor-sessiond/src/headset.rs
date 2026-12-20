//! Headset detection (`doc_session_daemons.md` SD15): when a card's combo jack starts offering
//! both a headset microphone and a headphone microphone, something was plugged into it, and the
//! server cannot tell which. More than [`SETTLE`] after the session started, the daemon asks
//! `athanor-osd` through `os.athanor.Osd1.ConfirmHeadset(u card)` (doc_osd.md OD19), once per
//! plug: the jack must stop offering them, an unplug, before it is asked again. The choice
//! itself is the overlay's, applied through the audio model (`athanor_services::headset`).

use std::collections::HashMap;
use std::future::Future;
use std::time::{Duration, Instant};

use athanor_services::audio::{AudioState, Card};
use athanor_services::headset::combo;
use tokio::sync::watch;

/// No question this soon after the session started: a jack plugged at login is the person's
/// setup, not a plug (cosmic-settings-daemon waits as long).
pub const SETTLE: Duration = Duration::from_secs(1);
/// How long `ConfirmHeadset` may take. The overlay answers once it has taken the question,
/// before its surface shows the dialog, which it still drops while another dialog is open.
pub const CALL: Duration = Duration::from_secs(5);

/// Whether each card's combo jack offered both microphones at the last look.
#[derive(Debug, Default)]
pub struct Plugs {
    offered: HashMap<u32, bool>,
}

impl Plugs {
    /// The cards to ask about now: those whose jack started offering both microphones since
    /// the last look, `since_start` after the session started. A card seen for the first time
    /// is only noted, as is every card while the model has none (its server is away).
    pub fn update(&mut self, cards: &[Card], since_start: Duration) -> Vec<u32> {
        let seen: HashMap<u32, bool> = cards
            .iter()
            .map(|card| (card.index, combo(card).is_some()))
            .collect();
        let ask = seen
            .iter()
            .filter(|(index, now)| **now && self.offered.get(index) == Some(&false))
            .filter(|_| since_start > SETTLE)
            .map(|(index, _)| *index)
            .collect();
        self.offered = seen;
        ask
    }
}

/// Asks `confirm` about each plug the audio model reports, from `started`, until the model
/// ends. A refused or failed call is logged and detection goes on; the server's own choice
/// stands for that plug.
pub async fn follow<F, Fut>(
    mut audio: watch::Receiver<AudioState>,
    started: Instant,
    mut confirm: F,
) where
    F: FnMut(u32) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    let mut plugs = Plugs::default();
    loop {
        let cards = audio.borrow_and_update().cards.clone();
        let mut asked = plugs.update(&cards, started.elapsed());
        asked.sort_unstable();
        for card in asked {
            match confirm(card).await {
                Ok(()) => tracing::info!(
                    card,
                    "athanor-osd took the combo jack's question; it shows the dialog unless another is open"
                ),
                Err(error) => tracing::warn!(
                    card,
                    %error,
                    "ConfirmHeadset failed; the server's own choice stands"
                ),
            }
        }
        if audio.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use athanor_services::audio::{Port, PortKind};
    use std::sync::{Arc, Mutex};

    const LATER: Duration = Duration::from_secs(30);

    fn port(name: &str, input: bool, kind: PortKind, available: bool) -> Port {
        Port {
            name: name.into(),
            input,
            kind,
            available,
            group: Some("Headphone Mic".into()),
            profiles: vec!["duplex".into()],
        }
    }

    /// A card whose combo jack is `plugged`, with `mics` of its two microphones.
    fn card(index: u32, plugged: bool, mics: usize) -> Card {
        let mut ports = vec![
            port("headset-mic", true, PortKind::Headset, plugged),
            port("headphone-mic", true, PortKind::Mic, plugged),
        ];
        ports.truncate(mics);
        Card {
            index,
            name: format!("card{index}"),
            label: "Built-in Audio".into(),
            profiles: Vec::new(),
            active: Some("duplex".into()),
            ports,
        }
    }

    #[test]
    fn a_combo_jack_offering_both_ports_after_a_plug_asks_once() {
        let mut plugs = Plugs::default();
        assert!(
            plugs.update(&[card(3, false, 2)], LATER).is_empty(),
            "seen first"
        );
        assert_eq!(plugs.update(&[card(3, true, 2)], LATER), [3]);
        assert!(plugs.update(&[card(3, true, 2)], LATER).is_empty(), "once");
        assert!(plugs.update(&[card(3, false, 2)], LATER).is_empty());
        assert_eq!(plugs.update(&[card(3, true, 2)], LATER), [3], "a new plug");
    }

    #[test]
    fn nothing_is_asked_within_1_s_of_the_session_start() {
        let mut plugs = Plugs::default();
        plugs.update(&[card(3, false, 2)], Duration::ZERO);
        assert!(plugs
            .update(&[card(3, true, 2)], Duration::from_millis(900))
            .is_empty());
        assert!(
            plugs.update(&[card(3, true, 2)], LATER).is_empty(),
            "the jack plugged at the start is not asked later"
        );
        let mut at_login = Plugs::default();
        assert!(at_login.update(&[card(3, true, 2)], LATER).is_empty());
    }

    #[test]
    fn a_card_already_chosen_since_the_plug_is_not_asked_again() {
        let mut plugs = Plugs::default();
        plugs.update(&[card(3, false, 2)], LATER);
        assert_eq!(plugs.update(&[card(3, true, 2)], LATER), [3]);
        // The choice switched the card's ports: the jack still offers both microphones.
        let mut chosen = card(3, true, 2);
        chosen.active = Some("other".into());
        assert!(plugs.update(&[chosen], LATER).is_empty());
        // The server went away and came back: its cards are seen anew, not plugged.
        assert!(plugs.update(&[], LATER).is_empty());
        assert!(plugs.update(&[card(3, true, 2)], LATER).is_empty());
    }

    #[test]
    fn a_card_with_one_input_port_is_not_asked() {
        let mut plugs = Plugs::default();
        plugs.update(&[card(3, false, 1)], LATER);
        assert!(plugs.update(&[card(3, true, 1)], LATER).is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_refused_or_failed_confirm_headset_is_logged_and_detection_goes_on() {
        let state = |plugged| AudioState {
            cards: vec![card(3, plugged, 2)],
            settled: true,
            ..AudioState::default()
        };
        let (sender, audio) = watch::channel(state(false));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let calls = asked.clone();
        let started = Instant::now() - LATER;
        let follower = tokio::spawn(follow(audio, started, move |card| {
            let calls = calls.clone();
            async move {
                let mut calls = calls.lock().expect("calls");
                calls.push(card);
                // The first call is refused, as a caller of another unit would be.
                if calls.len() == 1 {
                    Err("org.freedesktop.DBus.Error.AccessDenied".to_owned())
                } else {
                    Ok(())
                }
            }
        }));
        for plugged in [true, false, true] {
            tokio::task::yield_now().await;
            sender.send_replace(state(plugged));
            tokio::task::yield_now().await;
        }
        drop(sender);
        follower.await.expect("the follower ends with the model");
        assert_eq!(*asked.lock().expect("calls"), [3, 3]);
    }
}
