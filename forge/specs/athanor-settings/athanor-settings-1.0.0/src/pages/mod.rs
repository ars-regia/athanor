//! The pages of doc_settings.md SE3, one file each. A page joins the build with its file and one
//! line of [`PAGES`]: the window lists, opens and draws only the pages named there, and takes
//! each page's title and sections from the registry of athanor-settings-core.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use athanor_controls::sal::widgets::Look as ControlsLook;
use athanor_controls::sal::Turn;
use athanor_controls::Services;
use athanor_sal::{Event, Image, Ui, WidgetId};
use athanor_settings_core::registry::Registry;

use crate::i18n::tr;
use crate::info::Info;
use crate::look::Look;
use crate::row;

pub(crate) mod about;
pub mod accessibility;
pub mod appearance;
pub mod datetime;
pub mod desktop;
pub mod displays;
pub mod keyboard;
pub mod mouse;
pub mod power;
pub mod region;
pub mod sound;
pub(crate) mod sysbus;
pub mod wallpaper;

/// Dirty flag shared with a page's asynchronous callbacks (GLib main context, D-Bus replies) so
/// the window redraws or refreshes the active page on the next turn.
#[derive(Clone, Default)]
pub struct Notifier(Rc<Cell<bool>>);

impl Notifier {
    /// Marks the active page dirty for the next window turn.
    pub fn notify(&self) {
        self.0.set(true);
    }

    /// Reads and clears the dirty flag.
    pub fn take(&self) -> bool {
        self.0.replace(false)
    }
}

/// What the window lends a page while it checks presence, draws, handles an event or runs a turn.
pub struct Ctx<'a> {
    pub look: &'a Look,
    pub registry: &'a Registry,
    pub info: &'a RefCell<Info>,
    /// The system's name and version, from os-release.
    pub system: Option<&'a str>,
    /// Shared service models from `athanor-services`, when the Tokio runtime started.
    pub services: Option<&'a Services>,
    /// Marks the active page dirty from an asynchronous callback.
    pub dirty: &'a Notifier,
}

impl<'a> Ctx<'a> {
    /// Adapts Settings' [`Look`] to the look expected by embedded `athanor-controls` Sal pages.
    pub fn controls_look(
        &self,
        icon: impl FnMut(&'static str) -> Option<Image> + 'a,
        icon_size: f32,
    ) -> ControlsLook<'a> {
        ControlsLook {
            icon: Box::new(icon),
            icon_size,
            caption: self.look.caption(),
            secondary: self.look.secondary(),
            radio_gap: None,
            above: None,
        }
    }
}

/// A page of the window. The window makes one of each at start and keeps it for the life of
/// the process (SE5), so what a page has read survives the window's close.
pub trait Page {
    /// Whether this page should be listed in the sidebar and landing groups (SE3).
    fn present(&self, _ctx: &Ctx) -> bool {
        true
    }

    /// Draws the page into `page`, the column beside the sidebar, which the window has emptied.
    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, page: WidgetId);

    /// A refusal not yet spoken. The window asks after a draw until there is none
    /// ([`refusals`]), so each call takes away what it gives. No default: a page that shows an
    /// error must have it spoken.
    fn refusal(&mut self) -> Option<String>;

    /// An event of the page's own widgets; the window keeps the search and the links. A
    /// read-only page has none.
    fn event(&mut self, _ctx: &Ctx, _ui: &mut Ui, _event: &Event) {}

    /// Applies any asynchronous model updates that arrived since the last frame.
    fn turn(&mut self, _ctx: &Ctx, _ui: &mut Ui) -> Turn {
        Turn::Unchanged
    }
    /// The window leaves the page, for another or for the same one shown again: what the page
    /// keeps for its next draw of the same view goes, an error shown included. No default:
    /// every page decides.
    fn leave(&mut self);

    /// Whether [`Page::leave`] keeps a refusal not yet spoken, which the page then shows and
    /// has spoken at its next draw. Any other page speaks its own before the person or a `Show`
    /// leads elsewhere, and loses it when it goes or the window closes.
    fn keeps_refusal(&self) -> bool {
        false
    }

    /// The first control of the registry's section `id`, as drawn.
    fn section(&self, _id: &str) -> Option<WidgetId> {
        None
    }
}

/// Every refusal `page` has not spoken yet, as one text.
pub(crate) fn refusals(page: &mut dyn Page) -> Option<String> {
    let said: Vec<_> = std::iter::from_fn(|| page.refusal()).collect();
    (!said.is_empty()).then(|| said.join(" "))
}

/// The note of a row whose last write was refused, with the reason.
pub(crate) fn not_saved(error: &str) -> String {
    tr("Not saved: {}").replacen("{}", error, 1)
}

/// What a control of a page writes, and the row a refusal of that write is shown on.
pub(crate) trait Bind: Copy + PartialEq {
    /// The row a refusal is shown on: one control, or several that write the same value.
    type Slot: PartialEq;

    /// The row this control's refusal is shown on; `None` when the page shows none on a note.
    fn slot(self) -> Option<Self::Slot>;
}

/// A row of a page bound to a stored value: the control it adds, its title, and the note it
/// shows while no refusal is.
pub(crate) struct RowSpec<'a, C> {
    pub control: C,
    pub title: &'a str,
    pub note: String,
}

/// The controls a page has drawn, what each writes, and the last writes refused with the rows
/// they are shown on. When a refusal is cleared is the page's rule: [`Bound::saved`] or
/// [`Bound::saved_at`].
pub(crate) struct Bound<C: Bind> {
    controls: Vec<(WidgetId, C)>,
    /// One a row, in order: those that came since the last was spoken, or that were spoken
    /// together.
    errors: Vec<(C::Slot, String)>,
    /// The refusals have not been spoken yet.
    fresh: bool,
}

impl<C: Bind> Default for Bound<C> {
    fn default() -> Self {
        Self {
            controls: Vec::new(),
            errors: Vec::new(),
            fresh: false,
        }
    }
}

/// What a service answered to a write of a control: taken, or why not.
pub(crate) type Reply<C> = (C, Result<(), String>);

impl<C: Bind> Bound<C> {
    /// Forgets the controls drawn, before the page is drawn anew; the refusal stays.
    pub fn clear_controls(&mut self) {
        self.controls.clear();
    }

    /// Records the control `id` of the page.
    pub fn push(&mut self, id: WidgetId, control: C) {
        self.controls.push((id, control));
    }

    /// The control drawn as the widget `id`.
    pub fn find(&self, id: WidgetId) -> Option<C> {
        self.controls
            .iter()
            .find(|(widget, _)| *widget == id)
            .map(|&(_, control)| control)
    }

    /// The widget `control` was drawn as.
    pub fn widget(&self, control: C) -> Option<WidgetId> {
        self.controls
            .iter()
            .find(|&&(_, each)| each == control)
            .map(|&(id, _)| id)
    }

    /// Records the refusal of `control`'s write, to show on its row in place of its earlier one
    /// and of those already spoken. A control with no row keeps none: its page shows the
    /// refusal its own way.
    pub fn refuse(&mut self, control: C, error: String) {
        if let Some(slot) = control.slot() {
            let fresh = std::mem::replace(&mut self.fresh, true);
            self.errors.retain(|(at, _)| fresh && *at != slot);
            self.errors.push((slot, error));
        }
    }

    /// The refusals to speak, once: what the rows show.
    pub fn refusal(&mut self) -> Option<String> {
        self.refusal_as(|_, error| not_saved(error))
    }

    /// [`Bound::refusal`], each in the words `say` has for its row.
    pub fn refusal_as(&mut self, say: impl Fn(&C::Slot, &str) -> String) -> Option<String> {
        let fresh = std::mem::take(&mut self.fresh) && !self.errors.is_empty();
        fresh.then(|| {
            let said: Vec<_> = self
                .errors
                .iter()
                .map(|(at, error)| say(at, error))
                .collect();
            said.join(" ")
        })
    }

    /// A write succeeded: the refusals go, whatever their rows. Whether there was one.
    pub fn saved(&mut self) -> bool {
        !std::mem::take(&mut self.errors).is_empty()
    }

    /// The page was left: refusals already spoken go, those not yet spoken stay for the next
    /// draw. For a page that [`Page::keeps_refusal`].
    pub fn left(&mut self) {
        if !self.fresh {
            self.errors.clear();
        }
    }

    /// A write of `control` succeeded: the refusal on that control's row goes. Whether there
    /// was one.
    pub fn saved_at(&mut self, control: C) -> bool {
        let before = self.errors.len();
        let slot = control.slot();
        self.errors.retain(|(at, _)| slot.as_ref() != Some(at));
        self.errors.len() != before
    }

    /// Takes the answers to writes that came since the last draw, in the order they came.
    pub fn answered(&mut self, replies: Vec<Reply<C>>) {
        for (control, reply) in replies {
            match reply {
                Ok(()) => {
                    self.saved_at(control);
                }
                Err(error) => self.refuse(control, error),
            }
        }
    }

    /// The reason of the refusal shown on `control`'s row, if one is.
    pub fn error(&self, control: C) -> Option<&str> {
        let slot = control.slot()?;
        let (_, error) = self.errors.iter().find(|(at, _)| *at == slot)?;
        Some(error)
    }

    /// The note of `control`'s row: the refusal of its last write, else `note`.
    pub fn note(&self, control: C, note: String) -> String {
        self.error(control).map_or(note, not_saved)
    }

    /// Adds a switch row, on when `on`.
    pub fn switch(&mut self, ui: &mut Ui, parent: WidgetId, row: RowSpec<C>, on: bool) {
        let note = self.note(row.control, row.note);
        let id = row::switch(ui, parent, row.title, Some(&note), on);
        self.push(id, row.control);
    }

    /// Adds a drop-down row over `items`, with `selected` chosen.
    pub fn drop_down(
        &mut self,
        ui: &mut Ui,
        parent: WidgetId,
        look: &Look,
        row: RowSpec<C>,
        items: &[&str],
        selected: usize,
    ) {
        let note = self.note(row.control, row.note);
        let id = row::drop_down(ui, parent, look, row.title, Some(&note), items, selected);
        self.push(id, row.control);
    }
}

/// A page of this build: its id in the registry (SE4) and how it is made.
pub struct PageDef {
    pub id: &'static str,
    pub new: fn() -> Box<dyn Page>,
}

/// The pages this build draws (SE26), in no particular order: the registry orders the sidebar.
pub const PAGES: &[PageDef] = &[
    PageDef {
        id: "accessibility",
        new: accessibility::new,
    },
    PageDef {
        id: "appearance",
        new: appearance::new,
    },
    PageDef {
        id: "desktop",
        new: desktop::new,
    },
    PageDef {
        id: "keyboard",
        new: keyboard::new,
    },
    PageDef {
        id: "datetime",
        new: datetime::new,
    },
    PageDef {
        id: "mouse",
        new: mouse::new,
    },
    PageDef {
        id: "wallpaper",
        new: wallpaper::new,
    },
    PageDef {
        id: "about",
        new: about::new,
    },
    PageDef {
        id: "sound",
        new: sound::new,
    },
    PageDef {
        id: "power",
        new: power::new,
    },
    PageDef {
        id: "displays",
        new: displays::new,
    },
    PageDef {
        id: "region",
        new: region::new,
    },
];

/// Whether this build draws the page `id`.
pub fn built(id: &str) -> bool {
    PAGES.iter().any(|page| page.id == id)
}

#[cfg(test)]
pub(crate) mod test_harness {
    use athanor_sal::Kind;
    use athanor_style::appearance::Appearance;

    use super::*;

    use athanor_services::audio::{AudioCommand, AudioState};
    use athanor_services::battery::{BatteryCommand, BatteryState};
    use tokio::sync::{mpsc, watch};

    /// Models of a test: the states it publishes and the commands the page sends, with no bus
    /// and no sound server.
    pub struct Models {
        pub services: Services,
        pub audio: watch::Sender<AudioState>,
        pub audio_commands: mpsc::UnboundedReceiver<AudioCommand>,
        pub battery: watch::Sender<BatteryState>,
        pub battery_commands: mpsc::UnboundedReceiver<BatteryCommand>,
    }

    impl Models {
        pub fn new() -> Models {
            let (battery, battery_rx) = watch::channel(BatteryState::default());
            let (battery_tx, battery_commands) = mpsc::unbounded_channel();
            let (audio, audio_rx) = watch::channel(AudioState::default());
            let (audio_tx, audio_commands) = mpsc::unbounded_channel();
            let (_network, network_rx) = watch::channel(None);
            let (network_tx, _) = mpsc::unbounded_channel();
            let (_bluetooth, bluetooth_rx) = watch::channel(None);
            let (bluetooth_tx, _) = mpsc::unbounded_channel();
            let (_media, media_rx) = watch::channel(Default::default());
            let (media_tx, _) = mpsc::unbounded_channel();
            Models {
                services: Services {
                    battery: (battery_rx, battery_tx),
                    network: (network_rx, network_tx),
                    bluetooth: (bluetooth_rx, bluetooth_tx),
                    audio: (audio_rx, audio_tx),
                    media: (media_rx, media_tx),
                    backlight_root: std::path::PathBuf::from("/nonexistent"),
                },
                audio,
                audio_commands,
                battery,
                battery_commands,
            }
        }
    }

    /// Runs `test` with a main context of its own as the thread's default, where the models'
    /// bridge runs: each test runs on a thread of its own.
    pub fn on_context(test: impl FnOnce(&glib::MainContext)) {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| test(&context))
            .expect("a new context is free to own");
    }

    /// Lets the models' bridge run until it waits.
    pub fn settle(context: &glib::MainContext) {
        for _ in 0..50 {
            while context.iteration(false) {}
        }
    }

    /// In-memory harness for driving a [`Page`] without a display (SE25).
    pub struct Harness {
        pub look: Look,
        pub registry: Registry,
        pub info: RefCell<Info>,
        pub dirty: Notifier,
        pub ui: Ui,
        pub column: WidgetId,
        /// The models lent to the page; none unless a test hands it its own.
        pub services: Option<Services>,
    }

    impl Harness {
        pub fn new() -> Self {
            let look = crate::look::look(&Appearance::default());
            let mut ui = Ui::new("Settings", look.theme.clone(), false);
            let column = ui.add(Ui::ROOT, Kind::Column);
            Self {
                look,
                registry: Registry::new(),
                info: RefCell::default(),
                dirty: Notifier::default(),
                ui,
                column,
                services: None,
            }
        }

        pub fn ctx(&self) -> Ctx<'_> {
            Ctx {
                look: &self.look,
                registry: &self.registry,
                info: &self.info,
                system: Some("Athanor 1.0"),
                services: self.services.as_ref(),
                dirty: &self.dirty,
            }
        }

        pub fn draw(&mut self, page: &mut dyn Page) {
            self.ui.remove_children(self.column);
            let ctx = Ctx {
                look: &self.look,
                registry: &self.registry,
                info: &self.info,
                system: Some("Athanor 1.0"),
                services: self.services.as_ref(),
                dirty: &self.dirty,
            };
            page.draw(&ctx, &mut self.ui, self.column);
            if let Some(said) = refusals(page) {
                self.ui.announce(&said, athanor_sal::Priority::Polite);
            }
            self.ui.layout();
        }

        pub fn event(&mut self, page: &mut dyn Page, event: &Event) {
            let ctx = Ctx {
                look: &self.look,
                registry: &self.registry,
                info: &self.info,
                system: Some("Athanor 1.0"),
                services: self.services.as_ref(),
                dirty: &self.dirty,
            };
            page.event(&ctx, &mut self.ui, event);
        }

        /// Every widget, level by level from the root.
        fn widgets(&self) -> Vec<WidgetId> {
            let mut all = vec![Ui::ROOT];
            let mut at = 0;
            while let Some(&id) = all.get(at) {
                all.extend(&self.ui.widget(id).children);
                at += 1;
            }
            all
        }

        /// The switch named `title`.
        pub fn switch(&self, title: &str) -> WidgetId {
            self.widgets()
                .into_iter()
                .find(|&id| matches!(&self.ui.widget(id).kind, Kind::Switch { label, .. } if label == title))
                .unwrap_or_else(|| panic!("no switch {title:?}"))
        }

        /// The drop-down named `name`.
        pub fn drop_down(&self, name: &str) -> WidgetId {
            self.widgets()
                .into_iter()
                .find(|&id| matches!(&self.ui.widget(id).kind, Kind::DropDown(drop) if drop.name() == name))
                .unwrap_or_else(|| panic!("no drop-down {name:?}"))
        }

        /// The names of the drop-downs.
        pub fn drop_downs(&self) -> Vec<String> {
            self.widgets()
                .into_iter()
                .filter_map(|id| match &self.ui.widget(id).kind {
                    Kind::DropDown(drop) => Some(drop.name().to_owned()),
                    _ => None,
                })
                .collect()
        }

        /// The texts of the labels.
        pub fn labels(&self) -> Vec<String> {
            self.widgets()
                .into_iter()
                .filter_map(|id| match &self.ui.widget(id).kind {
                    Kind::Label(text) => Some(text.clone()),
                    _ => None,
                })
                .collect()
        }

        /// Draws the page again when it asked, as the window's turn does.
        fn redraw_if_dirty(&mut self, page: &mut dyn Page) {
            if self.dirty.take() {
                self.draw(page);
            }
        }

        /// Sets the switch `title` to `on` as a click does, and hands the page its event.
        pub fn toggle(&mut self, page: &mut dyn Page, title: &str, on: bool) {
            let id = self.switch(title);
            let event = self.ui.set_active(id, on).expect("the switch changed");
            self.event(page, &event);
            self.redraw_if_dirty(page);
        }

        /// Selects the tile of a grid or list labelled `label`, as a click does.
        pub fn select(&mut self, page: &mut dyn Page, label: &str) {
            let id = self
                .widgets()
                .into_iter()
                .find(
                    |&id| matches!(&self.ui.widget(id).kind, Kind::ListRow(text) if text == label),
                )
                .unwrap_or_else(|| panic!("no tile {label:?}"));
            // A click on the selected tile raises the event as well.
            let event = self.ui.select_row(id).unwrap_or(Event::Selected(id));
            self.event(page, &event);
            self.redraw_if_dirty(page);
        }

        /// Chooses item `at` of the drop-down `name` as its menu does.
        pub fn choose(&mut self, page: &mut dyn Page, name: &str, at: usize) {
            let id = self.drop_down(name);
            let Kind::DropDown(drop) = &self.ui.widget(id).kind else {
                unreachable!("a drop-down")
            };
            let items: Vec<String> = drop.items().to_vec();
            let items: Vec<&str> = items.iter().map(String::as_str).collect();
            self.ui.set_drop_down(id, &items, at);
            self.event(page, &Event::Changed(id));
            self.redraw_if_dirty(page);
        }

        pub fn turn(&mut self, page: &mut dyn Page) -> Turn {
            let turn = {
                let ctx = Ctx {
                    look: &self.look,
                    registry: &self.registry,
                    info: &self.info,
                    system: Some("Athanor 1.0"),
                    services: self.services.as_ref(),
                    dirty: &self.dirty,
                };
                page.turn(&ctx, &mut self.ui)
            };
            match turn {
                Turn::Rebuild => self.draw(page),
                Turn::Updated => {
                    self.ui.layout();
                }
                Turn::Unchanged => {
                    if self.dirty.take() {
                        self.draw(page);
                    }
                }
            }
            turn
        }
    }
}

#[cfg(test)]
mod tests {
    use athanor_sal::Kind;

    use super::*;

    #[test]
    fn every_page_of_the_build_is_a_page_of_the_registry_once() {
        let registry = Registry::new();
        for (index, page) in PAGES.iter().enumerate() {
            assert!(
                registry.page(page.id).is_some(),
                "{} is not in the registry",
                page.id
            );
            assert!(
                !PAGES
                    .iter()
                    .skip(index + 1)
                    .any(|other| other.id == page.id),
                "{} is built twice",
                page.id
            );
        }
    }

    /// A control of a test page: rows 0 and 1 share slot 0, `Silent` shows no refusal.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Probe {
        Row(u8),
        Silent,
    }

    impl Bind for Probe {
        type Slot = u8;

        fn slot(self) -> Option<u8> {
            match self {
                Probe::Row(at) => Some(at / 2),
                Probe::Silent => None,
            }
        }
    }

    /// The texts of the labels in the tree of `id`.
    fn texts(ui: &Ui, id: WidgetId) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![id];
        while let Some(at) = stack.pop() {
            if let Kind::Label(text) = &ui.widget(at).kind {
                out.push(text.clone());
            }
            stack.extend(ui.widget(at).children.iter().rev());
        }
        out
    }

    #[test]
    fn answers_are_taken_in_the_order_they_came() {
        use Probe::{Row, Silent};
        let no = |text: &str| Err(text.to_owned());
        let mut bound = Bound::<Probe>::default();
        // Each step: the answers of a draw, then what the rows 0 and 2 show and what is spoken.
        for (replies, first, third, spoken) in [
            (vec![(Row(0), no("a")), (Row(0), Ok(()))], None, None, None),
            (
                vec![(Row(0), no("a")), (Row(0), Ok(())), (Row(2), Ok(()))],
                None,
                None,
                None,
            ),
            (
                vec![(Row(0), Ok(())), (Row(0), no("b"))],
                Some("b"),
                None,
                Some("Not saved: b"),
            ),
            // Shown already: not spoken again, then replaced by another row's.
            (
                vec![(Row(2), Ok(())), (Silent, no("c"))],
                Some("b"),
                None,
                None,
            ),
            (
                vec![(Row(0), Ok(())), (Row(2), no("d"))],
                None,
                Some("d"),
                Some("Not saved: d"),
            ),
            // Neither was spoken yet: the second does not take the place of the first.
            (
                vec![(Row(0), no("e")), (Row(2), no("f"))],
                Some("e"),
                Some("f"),
                Some("Not saved: e Not saved: f"),
            ),
            (
                vec![(Row(2), no("g"))],
                None,
                Some("g"),
                Some("Not saved: g"),
            ),
        ] {
            let step = format!("{replies:?}");
            bound.answered(replies);
            assert_eq!(bound.error(Row(0)), first, "{step}");
            assert_eq!(bound.error(Row(2)), third, "{step}");
            assert_eq!(bound.refusal().as_deref(), spoken, "{step}");
        }
    }

    #[test]
    fn a_refusal_is_the_note_of_its_row_alone() {
        let mut bound = Bound::<Probe>::default();
        let plain = || "Plain".to_owned();
        assert_eq!(bound.note(Probe::Row(0), plain()), "Plain");
        bound.refuse(Probe::Row(0), "read-only".to_owned());
        assert_eq!(bound.note(Probe::Row(0), plain()), "Not saved: read-only");
        assert_eq!(
            bound.error(Probe::Row(1)),
            Some("read-only"),
            "a row shows the refusal of every control of its slot"
        );
        assert_eq!(bound.note(Probe::Row(2), plain()), "Plain");
        assert_eq!(bound.error(Probe::Silent), None);
        bound.refuse(Probe::Silent, "unseen".to_owned());
        assert_eq!(
            bound.error(Probe::Row(0)),
            Some("read-only"),
            "a control with no row keeps no refusal"
        );
        assert!(bound.refusal().is_some());
        bound.refuse(Probe::Row(2), "full".to_owned());
        assert_eq!(
            bound.error(Probe::Row(0)),
            None,
            "a refusal replaces the one already spoken"
        );
        assert_eq!(not_saved("full"), "Not saved: full");
    }

    #[test]
    fn a_control_is_found_by_its_widget_and_back() {
        let mut harness = test_harness::Harness::new();
        let mut bound = Bound::<Probe>::default();
        let first = harness.ui.add(harness.column, Kind::Row);
        let second = harness.ui.add(harness.column, Kind::Row);
        bound.push(first, Probe::Row(0));
        bound.push(second, Probe::Silent);
        assert_eq!(bound.find(first), Some(Probe::Row(0)));
        assert_eq!(bound.find(second), Some(Probe::Silent));
        assert_eq!(bound.find(harness.column), None);
        assert_eq!(bound.widget(Probe::Silent), Some(second));
        assert_eq!(bound.widget(Probe::Row(1)), None);
        bound.refuse(Probe::Row(0), "busy".to_owned());
        bound.clear_controls();
        assert_eq!(bound.find(first), None, "a new draw forgets the controls");
        assert_eq!(
            bound.error(Probe::Row(0)),
            Some("busy"),
            "and keeps the refusal"
        );
    }

    #[test]
    fn a_write_clears_the_refusal_by_the_pages_rule() {
        let mut bound = Bound::<Probe>::default();
        bound.refuse(Probe::Row(0), "busy".to_owned());
        assert!(
            !bound.saved_at(Probe::Row(2)),
            "a write of another row leaves it"
        );
        assert!(!bound.saved_at(Probe::Silent));
        assert_eq!(bound.error(Probe::Row(0)), Some("busy"));
        assert!(
            bound.saved_at(Probe::Row(1)),
            "a write of its row clears it"
        );
        assert_eq!(bound.error(Probe::Row(0)), None);
        assert!(!bound.saved_at(Probe::Row(0)));

        bound.refuse(Probe::Row(0), "busy".to_owned());
        assert!(bound.saved(), "any write clears it");
        assert_eq!(bound.error(Probe::Row(0)), None);
        assert!(!bound.saved());
    }

    #[test]
    fn a_row_shows_its_controls_refusal_and_records_the_control() {
        let mut harness = test_harness::Harness::new();
        let mut bound = Bound::<Probe>::default();
        bound.refuse(Probe::Row(0), "busy".to_owned());
        let (look, ui, column) = (&harness.look, &mut harness.ui, harness.column);
        let spec = |control, title| RowSpec {
            control,
            title,
            note: "Plain".to_owned(),
        };
        bound.switch(ui, column, spec(Probe::Row(1), "Refused"), true);
        bound.switch(ui, column, spec(Probe::Row(2), "Kept"), false);
        bound.drop_down(
            ui,
            column,
            look,
            spec(Probe::Silent, "Silent"),
            &["a", "b"],
            1,
        );

        let refused = bound.widget(Probe::Row(1)).expect("the switch is recorded");
        assert!(ui.is_active(refused));
        assert_eq!(texts(ui, refused), ["Not saved: busy"]);
        let kept = bound.widget(Probe::Row(2)).expect("the switch is recorded");
        assert!(!ui.is_active(kept));
        assert_eq!(texts(ui, kept), ["Plain"]);
        let chosen = bound
            .widget(Probe::Silent)
            .expect("the drop-down is recorded");
        assert_eq!(ui.chosen(chosen), Some(1));
        let row = ui
            .widget(chosen)
            .parent
            .expect("the drop-down is in its row");
        assert_eq!(texts(ui, row), ["Silent", "Plain"]);
    }

    #[test]
    fn notifier_sets_and_clears_dirty_flag() {
        let notifier = Notifier::default();
        assert!(!notifier.take());
        notifier.notify();
        assert!(notifier.take());
        assert!(!notifier.take());
    }

    #[test]
    fn controls_look_carries_settings_caption_and_secondary_ink() {
        let harness = test_harness::Harness::new();
        let ctx = harness.ctx();
        let clook = ctx.controls_look(|_| None, 16.0);
        assert_eq!(clook.icon_size, 16.0);
        assert_eq!(clook.caption, harness.look.caption());
        assert_eq!(clook.secondary, harness.look.secondary());
    }

    #[test]
    fn harness_draws_about_and_tracks_turns() {
        let mut harness = test_harness::Harness::new();
        let mut about = about::About {
            hardware: Some(crate::info::Hardware {
                processor: None,
                memory: None,
                graphics: Vec::new(),
                disk: None,
            }),
        };
        assert!(about.present(&harness.ctx()));
        harness.draw(&mut about);
        assert!(!harness.ui.widget(harness.column).children.is_empty());
        harness.event(&mut about, &Event::Clicked(harness.column));
        harness.dirty.notify();
        assert_eq!(harness.turn(&mut about), Turn::Unchanged);
        assert!(!harness.dirty.take(), "turn cleared the dirty flag");
    }
}
