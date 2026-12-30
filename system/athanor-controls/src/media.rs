//! The media controls' player (doc_bar.md, BR3): the first MPRIS player on the session bus,
//! by name, followed by the model in athanor-services while it owns its name. A player that
//! appears or leaves makes the choice again.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use athanor_services::media::{MediaCommand, MediaState, Track};
use tokio::sync::{mpsc, watch};

use crate::bridge;

#[derive(Clone, Debug, PartialEq)]
pub struct NowPlaying {
    pub track: Track,
    pub playing: bool,
    pub can_next: bool,
    pub can_previous: bool,
}

pub struct Media {
    /// The model's last state, which `bridge::follow` keeps current.
    state: RefCell<MediaState>,
    refused: Cell<u32>,
    commands: mpsc::UnboundedSender<MediaCommand>,
    failed: Rc<dyn Fn()>,
}

impl Media {
    /// `notify` runs when the state changed; `failed` when a player refused a command or did
    /// not answer, or when the model has ended.
    pub fn new(
        (states, commands): (
            watch::Receiver<MediaState>,
            mpsc::UnboundedSender<MediaCommand>,
        ),
        notify: impl Fn() + 'static,
        failed: impl Fn() + 'static,
    ) -> Rc<Media> {
        let failed: Rc<dyn Fn()> = Rc::new(failed);
        let media = Rc::new(Media {
            state: RefCell::new(MediaState::default()),
            refused: Cell::new(0),
            commands,
            failed: failed.clone(),
        });
        let weak = Rc::downgrade(&media);
        bridge::follow(states, move |state| {
            let Some(media) = weak.upgrade() else { return };
            let refused = media.refused.replace(state.refused) != state.refused;
            media.state.replace(state.clone());
            notify();
            if refused {
                failed();
            }
        });
        media
    }

    /// Whether the media controls show what they will keep showing: the players were
    /// listed, and the followed one, if any, has answered with its properties.
    pub fn settled(&self) -> bool {
        self.state.borrow().settled
    }

    pub fn now(&self) -> Option<NowPlaying> {
        let state = self.state.borrow();
        let player = state.current_player()?;
        Some(NowPlaying {
            track: player.track.clone()?,
            playing: player.playing,
            can_next: player.can_next,
            can_previous: player.can_previous,
        })
    }

    /// Hands `command` to the model, which carries it out on the followed player; the `failed`
    /// of [`Media::new`] runs if the player refuses it or does not answer, or if the model has
    /// ended.
    pub fn command(&self, command: MediaCommand) {
        if self.commands.send(command).is_err() {
            tracing::warn!("the media model ended; the command is dropped");
            (self.failed)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_the_model_no_longer_takes_is_a_failure() {
        let context = glib::MainContext::new();
        let failures = context.with_thread_default(|| {
            let (_states, states) = watch::channel(MediaState::default());
            let (commands, received) = mpsc::unbounded_channel();
            let failures = Rc::new(Cell::new(0));
            let counted = failures.clone();
            let failed = move || counted.set(counted.get() + 1);
            let media = Media::new((states, commands), || {}, failed);
            media.command(MediaCommand::Next);
            assert_eq!(failures.get(), 0, "taken");
            drop(received);
            media.command(MediaCommand::Next);
            failures.get()
        });
        assert_eq!(failures.expect("the context is this thread's"), 1);
    }
}
