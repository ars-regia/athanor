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
use crate::ui::look;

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
        let (mut ui, frame) =
            look::popover(&tr("Sound"), controls::theme(cx.theme), cx.rtl, cx.top);
        let media = media_icons(cx);
        self.page.build(
            &mut ui,
            frame,
            media,
            &controls::look(cx.icons, cx.scale, cx.rtl, cx.secondary),
        );
        Some(ui)
    }

    fn kept_focus(&mut self) -> Option<WidgetId> {
        self.kept.take().and_then(|focused| self.page.widget(&focused))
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
