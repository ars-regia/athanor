//! The bar's audio (doc_bar.md, BR3), as the GTK bar's `ui/audio.rs` was: a button with the icon
//! of the device in use, and a popover with athanor-controls' audio page, the media controls
//! included. The module is hidden while the sound server reports no device, and without the
//! runtime of the models.

use athanor_bar::i18n::tr;
use athanor_controls::bridge;
use athanor_controls::sal::audio::{Focused, MediaIcons, Page};
use athanor_controls::sal::Turn;
use athanor_sal::{Event, Ui, WidgetId};

use super::{controls, Cx, Module, Reply, Start, ICON};

struct Audio {
    page: Page,
    /// The icon the buttons show, as last drawn; `None` while hidden.
    drawn: Option<&'static str>,
    /// The control focused in the popover a refresh built again, for the new one.
    kept: Option<Focused>,
}

pub fn new(_start: &Start) -> Option<Box<dyn Module>> {
    let Some(services) = bridge::services() else {
        tracing::warn!("no runtime for the models; the audio module is hidden");
        return None;
    };
    Some(Box::new(Audio {
        page: Page::new(&services),
        drawn: None,
        kept: None,
    }))
}

/// The icon of the device in use; `None` while there is none.
fn icon(page: &Page) -> Option<&'static str> {
    page.face().map(|face| face.icon)
}

impl Module for Audio {
    fn button(&mut self, cx: &mut Cx, ui: &mut Ui, group: WidgetId) -> Option<WidgetId> {
        self.drawn = icon(&self.page);
        let icon = cx.icons.reading(self.drawn?, ICON, cx.scale, cx.rtl);
        Some(
            cx.icons
                .button(ui, group, &icon, ICON, cx.scale, &tr("Sound"), None),
        )
    }

    fn stale(&self, _cx: &Cx) -> bool {
        icon(&self.page) != self.drawn
    }

    /// The captures open the popover once the media controls are final, as the GTK bar did: a
    /// popover keeps the size of its first frame.
    fn ready(&self) -> bool {
        self.page.face().is_some_and(|face| face.settled)
    }

    fn open(&mut self, cx: &mut Cx) -> Option<Ui> {
        let media = media_icons(cx);
        let (mut ui, under, look) = controls::popover(&tr("Sound"), controls::theme(cx.theme), cx);
        self.page.build(&mut ui, under, media, &look);
        Some(ui)
    }

    fn kept_focus(&mut self) -> Option<WidgetId> {
        self.kept
            .take()
            .and_then(|focused| self.page.widget(&focused))
    }

    fn event(&mut self, _cx: &mut Cx, ui: &mut Ui, event: Event) -> Reply {
        self.page.event(ui, &event);
        Reply::Stay
    }

    fn changed(&self) -> bool {
        self.page.changed()
    }

    fn closed(&mut self) {
        self.page.discarded();
    }

    fn refresh(&mut self, _cx: &mut Cx, ui: &mut Ui) -> Reply {
        if icon(&self.page).is_none() {
            // The last device left: the popover closes with its button.
            return Reply::Close;
        }
        let size = ui.size();
        let reply = match self.page.turn(ui) {
            Turn::Unchanged => Reply::Stay,
            // A device came or went, or a section or the media controls showed or hid: the
            // popover keeps its size once open, so it is built again at the new one.
            Turn::Rebuild => Reply::Reopen,
            Turn::Updated if ui.layout() != size => Reply::Reopen,
            Turn::Updated => Reply::Stay,
        };
        // As a stream comes, a screen reader's own voice among them: the keyboard stays.
        if reply == Reply::Reopen {
            self.kept = self.page.focused(ui);
        }
        reply
    }
}

/// The icons of the media controls at a module's size, in their right-to-left variants in a
/// right-to-left reading; `None` when the theme lacks one, and the buttons then show their
/// names.
fn media_icons(cx: &mut Cx) -> Option<MediaIcons> {
    let mut image = |name| controls::image(cx.icons, name, cx.scale, cx.rtl);
    Some(MediaIcons {
        size: f32::from(ICON),
        previous: image(MediaIcons::PREVIOUS)?,
        play: image(MediaIcons::PLAY)?,
        pause: image(MediaIcons::PAUSE)?,
        next: image(MediaIcons::NEXT)?,
    })
}

#[cfg(test)]
mod tests {
    use athanor_apps::sal::Icons;
    use athanor_sal::{Kind, Theme};
    use athanor_services::audio::{AudioState, Device, Stream};
    use athanor_services::media::{MediaState, Player, Track};
    use athanor_services::Services;

    use super::*;
    use crate::ui::bar::open_page;

    fn device(name: &str) -> Device {
        Device {
            name: name.into(),
            label: name.to_uppercase(),
            percent: 40.0,
            muted: false,
            balance: None,
            card: None,
        }
    }

    fn playing() -> MediaState {
        MediaState {
            players: vec![Player {
                bus_name: "org.mpris.MediaPlayer2.calmo".into(),
                identity: "Calmo".into(),
                track: Some(Track {
                    title: "Night Drive".into(),
                    artist: None,
                }),
                playing: true,
                can_next: true,
                can_previous: true,
                can_seek: false,
                position_us: None,
                length_us: None,
                art: None,
            }],
            current: Some(0),
            refused: 0,
            settled: true,
        }
    }

    /// The widget of `ui` that assistive technologies call `name`, among the buttons.
    fn button(ui: &Ui, name: &str) -> Option<WidgetId> {
        let mut stack = vec![Ui::ROOT];
        while let Some(id) = stack.pop() {
            match &ui.widget(id).kind {
                Kind::Button(label) | Kind::IconButton { label, .. } if label == name => {
                    return Some(id)
                }
                _ => {}
            }
            stack.extend(ui.widget(id).children.iter().copied());
        }
        None
    }

    #[test]
    fn the_note_of_a_failure_moves_no_control() {
        let models = Services::detached();
        models.media.send_replace(playing());
        models.audio.send_replace(AudioState {
            outputs: vec![device("speakers")],
            inputs: vec![device("mic")],
            settled: true,
            ..AudioState::default()
        });
        controls::tests::a_note_moves_no_control(|| Audio {
            page: Page::new(&models.services),
            drawn: None,
            kept: None,
        });
    }

    /// A screen reader starts to speak while the person is on the media buttons: its voice is a
    /// new stream, the popover grows and is built again, and the keyboard stays on the button.
    #[test]
    fn a_stream_that_comes_keeps_the_focus_on_the_button_in_the_popover_built_again() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let settle = || {
                    for _ in 0..50 {
                        while context.iteration(false) {}
                    }
                };
                let models = Services::detached();
                let state = AudioState {
                    outputs: vec![device("speakers")],
                    inputs: vec![device("mic")],
                    settled: true,
                    ..AudioState::default()
                };
                models.media.send_replace(playing());
                models.audio.send_replace(state.clone());
                let mut audio = Audio {
                    page: Page::new(&models.services),
                    drawn: None,
                    kept: None,
                };
                settle();
                let mut icons = Icons::new("Adwaita", Theme::default().text);
                let theme = Theme::default();
                let mut cx = Cx {
                    icons: &mut icons,
                    theme: &theme,
                    secondary: theme.text,
                    rtl: false,
                    top: true,
                    scale: 1,
                    connector: None,
                };
                let mut old = audio.open(&mut cx).expect("the popover");
                old.layout();
                let next = button(&old, "Next track").expect("the media buttons");
                old.set_focus(Some(next));
                assert_eq!(old.focus(), Some(next));

                let voice = |index| Stream {
                    index,
                    label: "speech-dispatcher-espeak-ng".into(),
                    percent: 100.0,
                    muted: false,
                };
                models.audio.send_replace(AudioState {
                    streams: vec![voice(64)],
                    ..state.clone()
                });
                settle();
                assert!(audio.changed());
                assert_eq!(audio.refresh(&mut cx, &mut old), Reply::Reopen, "it grew");

                // What Bar::open_popover builds for the reply, the popover it replaces at hand.
                let mut new = open_page(&mut audio, &mut cx, Some(&mut old)).expect("the popover");
                let next = button(&new, "Next track").expect("the media buttons");
                assert_eq!(new.focus(), Some(next));

                // Grown again, but opened anew rather than in place of the old one: the popup
                // gives its first control the focus, as at any opening.
                models.audio.send_replace(AudioState {
                    streams: vec![voice(64), voice(76)],
                    ..state
                });
                settle();
                new.layout();
                assert_eq!(audio.refresh(&mut cx, &mut new), Reply::Reopen, "it grew");
                let fresh = open_page(&mut audio, &mut cx, None).expect("the popover");
                assert_eq!(
                    fresh.focus(),
                    None,
                    "nothing carried into a popover opened anew"
                );
                assert_eq!(audio.kept_focus(), None, "the kept control is used once");
            })
            .expect("a new context is free to own");
    }
}
