//! The overlay's surfaces (doc_osd.md OD7 to OD11): one layer surface per output, opened once
//! and kept. Hidden, it is 1×1 on the background layer with nothing drawn, no input and out of
//! the accessibility tree; shown, it takes the overlay layer at the bottom of the output of the
//! active workspace, rises in and fades out, and names itself with its content as a status.
//! It shows a level (OD9) or a state, an icon and a short label; the compositor client's
//! layout and touchpad events go from here to the keys' core (OD6). The same surface draws the
//! end-of-session dialogs (OD18): centred on the overlay layer, with the keyboard while open,
//! Cancel focused; its answers go to the core. It draws the headset dialog (OD19) the same way,
//! and hands its answer to the audio model itself. Each output also gets a surface of its own
//! for its number (OD19), opened hidden and kept like the overlay's.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use athanor_osd::dialog::{Answer, Ask, DialogView};
use athanor_osd::headset::{HeadsetDialog, HeadsetView, Reply};
use athanor_osd::i18n::{self, tr, tr_with};
use athanor_osd::identify::{Change, Identify, Modes};
use athanor_osd::logic::{Compositor, Level, Notice, Source, Topic, View, CEILING, TIMEOUT};
use athanor_osd::pairing::PairingView;
use athanor_sal::driver::{Anchor, KeyboardInteractivity, Layer, OutputInfo};
use athanor_sal::{
    Application, Curve, Event, IconTheme, Image, Key, KeyModifiers, Kind, LayerOptions, LayerProbe,
    Motion, Pose, Rgba, RootRole, Shell, SurfaceId, TextStyle, Theme, Ui, WidgetId,
};
use athanor_services::audio::AudioCommand;
use athanor_services::headset::Choice;
use athanor_style::appearance::Appearance;
use athanor_style::sal;
use athanor_sulphur_client::{Client, Event as CompositorEvent};
use tokio::sync::mpsc::{error::TrySendError, Sender, UnboundedSender};
use tokio::sync::watch;

/// The layer shell's namespace of every overlay surface.
const NAMESPACE: &str = "athanor-osd";
/// From the bottom edge to the overlay's fill (OD8).
const MARGIN: i32 = 48;
/// How far the overlay rises as it enters (OD10). The surface keeps this much room beneath
/// the fill, since a motion moves the drawing, not the surface.
const RISE: f32 = 12.0;
/// The fill's width for a level: fixed, so that it does not jump with the number, and a
/// minimum for large text (OD10, OD11).
const WIDTH: f32 = 300.0;
/// The narrowest the bar gets, as the text grows.
const BAR_MIN: f32 = 160.0;
const ICON_SIZE: f32 = 16.0;
const ICON_THEME: &str = "Adwaita";
/// How often the value's 100 ms step is drawn.
const FRAME: Duration = Duration::from_millis(16);
/// The dialog's padding (OD18).
const DIALOG_PADDING: f32 = 24.0;
/// From the top edge to an output's number (OD19).
const NUMBER_MARGIN: i32 = 48;
/// The width of an output's number (OD19).
const NUMBER_SIDE: f32 = 96.0;

/// What reaches the surfaces from outside the toolkit's loop.
pub enum Input {
    View(View),
    /// The service cannot run: the loop ends with this error.
    Fail(String),
    Appearance(Appearance),
    /// A workspace became active on this output.
    Active(String),
    /// Open or update the end-of-session dialog, or close it (`None`), with a text to announce.
    Dialog(Option<DialogView>, Option<String>),
    /// `IdentifyOutputs` (`true`) or `DismissOutputIdentifiers` (`false`), OD19.
    Identify(bool),
    /// Open athanor-sessiond's pairing prompt, or close it (`None`), OD20.
    Pairing(Option<PairingView>),
    /// Ask what was plugged into this card's combo jack (OD19).
    Headset(u32),
}

/// The headset dialog's widgets (OD19).
struct Choices {
    headphones: WidgetId,
    headset: WidgetId,
    cancel: WidgetId,
    apply: WidgetId,
}

/// The dialog's buttons.
struct Buttons {
    /// The dialog these answer.
    id: u64,
    /// What the buttons that act would do: the action, what blocks it, what the confirming
    /// button says and what the firmware button says.
    confirms: (Ask, Vec<String>, String, Option<String>),
    cancel: WidgetId,
    confirm: WidgetId,
    firmware: Option<WidgetId>,
}

/// The pairing prompt on screen (OD20): its id and its buttons; a code to type has no Pair.
struct Prompt {
    id: u32,
    cancel: WidgetId,
    confirm: Option<WidgetId>,
}

/// The widgets of a shown overlay, in place for an update of the same shape.
#[derive(Clone, Copy)]
struct Widgets {
    level: WidgetId,
    number: WidgetId,
}

/// What a surface shows.
#[derive(Clone, Copy)]
enum Content {
    Level(Shape, Widgets),
    Notice,
}

/// What a level shows; a change of it builds the widgets again, a change of the value alone
/// does not.
#[derive(Clone, Copy, PartialEq)]
struct Shape {
    source: Source,
    muted: bool,
    max: u32,
    icon: &'static str,
}

impl Shape {
    fn of(level: &Level) -> Shape {
        Shape {
            source: level.source,
            muted: level.muted,
            // 100 or 150.
            max: level.max.round() as u32,
            icon: level.icon,
        }
    }
}

#[derive(Default)]
struct Surface {
    output: Option<String>,
    scale: u16,
    shown: Option<Content>,
    leaving: bool,
}

/// The level's bar moving to a new value (OD10).
struct Step {
    surface: SurfaceId,
    from: f64,
    to: f64,
    start: Instant,
}

pub struct Osd {
    inputs: Rc<RefCell<Vec<Input>>>,
    client: Option<Client>,
    appearance: Appearance,
    icons: IconTheme,
    images: HashMap<(&'static str, u16), Option<Image>>,
    surfaces: HashMap<SurfaceId, Surface>,
    /// The output of the workspace activated last.
    active: Option<String>,
    /// The last word of a session that did not end, and while it is on screen when it leaves:
    /// kept until it was there for its whole time, or something else took its place. The core's
    /// times do not count for it.
    held: Option<(Notice, Option<Instant>)>,
    held_wake: Wake,
    step: Option<Step>,
    /// The timer that draws the step, while one runs: at most one exists.
    timer: Option<glib::SourceId>,
    answers: Sender<(u64, Answer)>,
    /// The dialog on screen, on that surface.
    dialog: Option<(SurfaceId, Buttons)>,
    /// The person's answers to the pairing prompt, with its id, back to athanor-sessiond.
    pairing_answers: Sender<(u32, bool)>,
    /// The pairing prompt on screen, on that surface (OD20).
    pairing: Option<(SurfaceId, Prompt)>,
    /// The headset dialog (OD19), its surface and widgets while it is on screen, and the audio
    /// model its answer goes to.
    headset: HeadsetDialog,
    headset_wake: Wake,
    headset_ui: Option<(SurfaceId, Choices)>,
    audio: UnboundedSender<AudioCommand>,
    /// Monitor identification (OD19), and each output's number surface by output name.
    identify: Identify,
    numbers: HashMap<String, SurfaceId>,
    /// The outputs whose number surface was closed or refused: none opens there again until
    /// the output leaves and comes back, as for the overlay's own surface.
    refused: HashSet<String>,
    /// The display mode of the same outputs (OD14, F-osd-07), and the keys' core it goes to
    /// as a notice: only with the compositor client, as the layout and the touchpad.
    modes: Modes,
    core: Option<Sender<Compositor>>,
    /// Whether the overlay layer is this program's, asked before its bus name is taken, and
    /// where it is said that the question is answered: what a person must see waits for it.
    probe: LayerProbe,
    answered: watch::Sender<bool>,
}

impl Osd {
    /// The surfaces, fed by `inputs`; the compositor client's layout and touchpad events go to
    /// the keys' core through `compositor`, a dialog's answers through `answers` and the
    /// pairing prompt's through `pairing_answers`. The last pair is the question whether the
    /// overlay layer is this program's, and who hears whether it is answered.
    pub fn new(
        inputs: Rc<RefCell<Vec<Input>>>,
        client: Option<Client>,
        compositor: Sender<Compositor>,
        answers: Sender<(u64, Answer)>,
        pairing_answers: Sender<(u32, bool)>,
        audio: UnboundedSender<AudioCommand>,
        (probe, answered): (LayerProbe, watch::Sender<bool>),
    ) -> Osd {
        let appearance = Appearance::read();
        if let Some(client) = &client {
            let inputs = inputs.clone();
            let mut active = HashSet::new();
            // The group the compositor reports with the layouts, when the client first follows
            // them, is no change: group events count from the end of that delivery.
            let settled = Rc::new(std::cell::Cell::new(false));
            let mut armed = false;
            let sender = compositor.clone();
            client.connect_events(move |_, event| match event {
                CompositorEvent::WorkspaceAdded(workspace)
                | CompositorEvent::WorkspaceChanged(workspace) => {
                    // Activated now, not changed while active.
                    if workspace.active && active.insert(workspace.id) {
                        if let Some(output) = &workspace.output {
                            inputs.borrow_mut().push(Input::Active(output.clone()));
                        }
                    } else if !workspace.active {
                        active.remove(&workspace.id);
                    }
                }
                CompositorEvent::KeyboardLayouts(names) => {
                    forward(&sender, Compositor::Layouts(names.clone()));
                    if !std::mem::replace(&mut armed, true) {
                        let settled = settled.clone();
                        glib::idle_add_local_once(move || settled.set(true));
                    }
                }
                CompositorEvent::KeyboardGroup(group) if settled.get() => {
                    forward(&sender, Compositor::Group(*group));
                }
                CompositorEvent::Touchpad(on) => forward(&sender, Compositor::Touchpad(*on)),
                _ => {}
            });
            if let Err(error) = client.watch_keyboard_group() {
                tracing::warn!(%error, "the layout is not followed; its changes show nothing");
            }
            if let Err(error) = client.watch_touchpad() {
                tracing::warn!(%error, "the touchpad is not followed; its changes show nothing");
            }
        }
        {
            let inputs = inputs.clone();
            athanor_style::appearance::watch(move |appearance| {
                inputs.borrow_mut().push(Input::Appearance(appearance));
            });
        }
        Osd {
            inputs,
            core: client.is_some().then_some(compositor),
            client,
            appearance,
            icons: IconTheme::system(ICON_THEME),
            images: HashMap::new(),
            surfaces: HashMap::new(),
            active: None,
            held: None,
            held_wake: Wake::default(),
            step: None,
            timer: None,
            answers,
            dialog: None,
            pairing_answers,
            pairing: None,
            headset: HeadsetDialog::default(),
            headset_wake: Wake::default(),
            headset_ui: None,
            audio,
            identify: Identify::default(),
            numbers: HashMap::new(),
            refused: HashSet::new(),
            modes: Modes::default(),
            probe,
            answered,
        }
    }

    /// Says whether the compositor's answer is still awaited, when that changed.
    fn say_answered(&self) {
        let now = self.probe.answered();
        self.answered
            .send_if_modified(|said| std::mem::replace(said, now) != now);
    }

    /// Shows the outputs' numbers, opening a surface on an output that has none, or hides them.
    fn identify(&mut self, shell: &mut Shell, change: Change) {
        let Change::Show(numbers, text) = change else {
            let shown: Vec<SurfaceId> = self.numbers.values().copied().collect();
            for id in shown {
                self.hide_number(shell, id);
            }
            return;
        };
        for (output, number) in &numbers {
            // An output without its surface, refused or not yet opened, shows nothing.
            let Some(&id) = self.numbers.get(output) else {
                continue;
            };
            if let Some(slot) = shell.ui_mut(id) {
                *slot = number_ui(&self.appearance, *number);
            }
            for result in [
                shell.set_layer(id, &number_options(true)),
                shell.set_accessible(id, true),
            ] {
                if let Err(error) = result {
                    tracing::warn!(%error, output, "an output's number cannot show");
                }
            }
        }
        let gone: Vec<SurfaceId> = self
            .numbers
            .iter()
            .filter(|(output, _)| !numbers.iter().any(|(name, _)| name == *output))
            .map(|(_, id)| *id)
            .collect();
        for id in gone {
            self.hide_number(shell, id);
        }
        // One announcement for all of them, from the active output's number.
        let speaker = self
            .active
            .as_ref()
            .and_then(|active| self.numbers.get(active))
            .or_else(|| {
                numbers
                    .first()
                    .and_then(|(output, _)| self.numbers.get(output))
            });
        if let Some(ui) = speaker.and_then(|id| shell.ui_mut(*id)) {
            ui.announce(&text, athanor_sal::Priority::Polite);
        }
    }

    fn hide_number(&mut self, shell: &mut Shell, id: SurfaceId) {
        if let Some(slot) = shell.ui_mut(id) {
            *slot = hidden(&self.appearance);
        }
        for result in [
            shell.set_layer(id, &number_options(false)),
            shell.set_accessible(id, false),
        ] {
            if let Err(error) = result {
                tracing::warn!(%error, "an output's number cannot hide");
            }
        }
    }

    /// The outputs' numbers: the calls, the settled changes of the enabled outputs and the
    /// timeout (OD19); and a settled change of their display mode, sent to the keys' core to
    /// show as a notice (OD14, F-osd-07).
    fn identify_turn(&mut self, shell: &mut Shell, calls: Vec<bool>) {
        let now = Instant::now();
        let before = [self.identify.deadline(), self.modes.deadline()];
        let outputs: Vec<String> = shell
            .outputs()
            .filter_map(|output| output.name.clone())
            .collect();
        let placed = shell
            .outputs()
            .filter_map(|output| {
                let at = output.logical_position.unwrap_or(output.location);
                output.name.clone().map(|name| (name, at))
            })
            .collect();
        self.refused.retain(|output| outputs.contains(output));
        for output in &outputs {
            if self.numbers.contains_key(output) || self.refused.contains(output) {
                continue;
            }
            let opened = shell.open_layer(
                hidden(&self.appearance),
                number_options(false),
                Some(output),
            );
            match opened.and_then(|id| shell.set_accessible(id, false).map(|()| id)) {
                Ok(id) => {
                    self.numbers.insert(output.clone(), id);
                }
                Err(error) => {
                    tracing::warn!(%error, output, "no surface for this output's number");
                    self.refused.insert(output.clone());
                }
            }
        }
        self.identify.outputs(outputs, now);
        let mut changes: Vec<Change> = calls
            .into_iter()
            .filter_map(|call| {
                if call {
                    self.identify.call(now)
                } else {
                    self.identify.dismiss()
                }
            })
            .collect();
        changes.extend(self.identify.tick(now));
        for change in changes {
            self.identify(shell, change);
        }
        self.modes.outputs(placed, now);
        if let Some((core, mode)) = self.core.as_ref().zip(self.modes.tick(now)) {
            forward(core, Compositor::DisplayMode(mode));
        }
        let after = [self.identify.deadline(), self.modes.deadline()];
        for (at, before) in after.into_iter().zip(before) {
            if let Some(at) = at.filter(|at| Some(*at) != before) {
                // ponytail: a timer per new deadline, never removed; a stale one only turns
                // the loop once more.
                glib::timeout_add_local_once(at.saturating_duration_since(now), || {});
            }
        }
    }

    /// Opens the dialog on the output of the active workspace, or updates the open one in
    /// place, keeping the button that has the focus.
    fn show_dialog(&mut self, shell: &mut Shell, view: &DialogView, announce: Option<String>) {
        let target = match &self.dialog {
            Some((surface, _)) => *surface,
            None => {
                let Some(target) = self.target(shell) else {
                    return;
                };
                self.hide_now(shell, target);
                target
            }
        };
        let (mut ui, open) = dialog_ui(&self.appearance, view);
        let shown = self
            .dialog
            .as_ref()
            .and_then(|(surface, buttons)| Some((shell.ui(*surface)?, buttons)));
        carry_dialog(shown, &mut ui, &open);
        if let Some(text) = announce {
            ui.announce(&text, athanor_sal::Priority::Polite);
        }
        if let Some(slot) = shell.ui_mut(target) {
            *slot = ui;
        }
        if self.dialog.is_none() {
            for result in [
                shell.set_layer(target, &dialog_options()),
                shell.set_accessible(target, true),
            ] {
                if let Err(error) = result {
                    tracing::error!(%error, "the dialog cannot show");
                }
            }
        }
        self.dialog = Some((target, open));
    }

    /// Closes the dialog: its surface hides at once.
    fn close_dialog(&mut self, shell: &mut Shell) {
        if let Some((surface, _)) = self.dialog.take() {
            self.hide_now(shell, surface);
        }
    }

    /// Hands the person's answer to the core, which closes the dialog.
    fn answer(&self, id: u64, answer: Answer) {
        match self.answers.try_send((id, answer)) {
            Ok(()) => {}
            Err(TrySendError::Full((_, answer))) => {
                tracing::warn!(?answer, "the keys' core is behind; the answer is dropped");
            }
            Err(TrySendError::Closed(_)) => {
                tracing::error!("the keys' core stopped; the answer is lost");
            }
        }
    }

    /// Opens the headset dialog for `card` on the output of the active workspace, or replaces
    /// the open one (OD19). An end-of-session dialog or a pairing prompt keeps the surface: the
    /// call is dropped with one journal line, and the server's own choice stands.
    fn show_headset(&mut self, shell: &mut Shell, card: u32) {
        if self.dialog.is_some() || self.pairing.is_some() {
            tracing::info!(card, "another dialog is open; ConfirmHeadset is dropped");
            return;
        }
        let target = match &self.headset_ui {
            Some((surface, _)) => *surface,
            None => {
                let Some(target) = self.target(shell) else {
                    return;
                };
                self.hide_now(shell, target);
                target
            }
        };
        let view = HeadsetView::new();
        let (mut ui, choices) = headset_ui(&self.appearance, &view);
        ui.set_focus(Some(choices.headphones));
        ui.announce(&view.question, athanor_sal::Priority::Polite);
        if let Some(slot) = shell.ui_mut(target) {
            *slot = ui;
        }
        for result in [
            shell.set_layer(target, &dialog_options()),
            shell.set_accessible(target, true),
        ] {
            if let Err(error) = result {
                tracing::error!(%error, "the headset dialog cannot show");
            }
        }
        self.headset_ui = Some((target, choices));
        self.headset.ask(card, Instant::now());
        self.headset_input(Instant::now());
    }

    /// A key or a click on the headset dialog: its 60 s start again, and the loop turns when
    /// they end.
    fn headset_input(&mut self, now: Instant) {
        self.headset.input(now);
        self.headset_wake.set(athanor_osd::headset::IDLE);
    }

    /// Closes the headset dialog with `reply`: Apply hands the choice to the audio model.
    fn answer_headset(&mut self, shell: &mut Shell, reply: Reply) {
        if let Some(command) = self.headset.answer(reply) {
            tracing::info!(?command, "the headset choice goes to the audio model");
            if self.audio.send(command).is_err() {
                tracing::error!("the audio model stopped; the headset choice is lost");
            }
        }
        self.headset_wake.cancel();
        if let Some((surface, _)) = self.headset_ui.take() {
            self.hide_now(shell, surface);
        }
    }

    /// The choice the headset dialog's radio group holds.
    fn headset_choice(&self, shell: &Shell) -> Option<Choice> {
        let (surface, choices) = self.headset_ui.as_ref()?;
        let ui = shell.ui(*surface)?;
        Some(if ui.is_active(choices.headset) {
            Choice::Headset
        } else {
            Choice::Headphones
        })
    }

    /// Opens athanor-sessiond's pairing prompt on the output of the active workspace (OD20).
    /// An end-of-session dialog keeps the surface: the prompt is answered no.
    fn show_pairing(&mut self, shell: &mut Shell, view: &PairingView) {
        if self.dialog.is_some() {
            self.answer_pairing(view.id, false);
            return;
        }
        let target = match &self.pairing {
            Some((surface, _)) => *surface,
            None => {
                let Some(target) = self.target(shell) else {
                    self.answer_pairing(view.id, false);
                    return;
                };
                self.hide_now(shell, target);
                target
            }
        };
        let (mut ui, prompt) = pairing_ui(&self.appearance, view);
        ui.announce(&view.question, athanor_sal::Priority::Polite);
        if let Some(slot) = shell.ui_mut(target) {
            *slot = ui;
        }
        for result in [
            shell.set_layer(target, &pairing_options()),
            shell.set_accessible(target, true),
        ] {
            if let Err(error) = result {
                tracing::error!(%error, "the pairing prompt cannot show");
            }
        }
        self.pairing = Some((target, prompt));
    }

    /// Closes the pairing prompt: its surface hides at once.
    fn close_pairing(&mut self, shell: &mut Shell) {
        if let Some((surface, _)) = self.pairing.take() {
            self.hide_now(shell, surface);
        }
    }

    /// Hands the person's answer to the prompt `id` back to athanor-sessiond, whose withdrawal
    /// closes it.
    fn answer_pairing(&self, id: u32, yes: bool) {
        match self.pairing_answers.try_send((id, yes)) {
            Ok(()) => {}
            // A dropped answer is a no, and athanor-sessiond's time limit closes the prompt.
            Err(TrySendError::Full(_)) => {
                tracing::warn!("the pairing relay is behind; the answer is dropped");
            }
            Err(TrySendError::Closed(_)) => {
                tracing::error!("the pairing relay stopped; the answer is lost");
            }
        }
    }

    fn image(&mut self, icon: &'static str, scale: u16, tint: Rgba) -> Option<Image> {
        let icons = &self.icons;
        self.images
            .entry((icon, scale))
            .or_insert_with(|| match icons.image(icon, ICON_SIZE as u16, scale) {
                Ok(image) => Some(image.tinted(tint)),
                Err(error) => {
                    tracing::warn!(icon, %error, "the overlay's icon is unavailable");
                    None
                }
            })
            .clone()
    }

    /// The widgets of `level` at `scale`, the level at `value`.
    fn build(&mut self, level: &Level, value: f64, scale: u16) -> Option<(Ui, Widgets)> {
        let theme = theme(&self.appearance);
        let tint = theme.text;
        let mut ui = Ui::new("", theme, i18n::is_rtl());
        ui.root_role = RootRole::Status;
        ui.title = level.text();
        let island = ui.island(Ui::ROOT, false, [0.0, 0.0, RISE, 0.0]);
        if let Some(image) = self.image(level.icon, scale, tint) {
            ui.image(island, image, ICON_SIZE, "");
        }
        let name = match level.source {
            Source::Output => tr("Volume"),
            Source::Input => tr("Microphone"),
            Source::Screen => tr("Brightness"),
            Source::Keyboard => tr("Keyboard brightness"),
        };
        // `level.max` is 100 or 150, above `CEILING`'s full mark: always taken.
        let bar = ui.level(island, &name, value, CEILING, level.max)?;
        // Mute draws the bar insensitive (OD9).
        ui.set_sensitive(bar, !level.muted);
        let number = ui.add(island, Kind::Label(number(level)));
        ui.set_text_style(
            number,
            TextStyle {
                scale: sal::size::BODY.scale,
                weight: sal::size::BODY.weight,
                features: vec![*b"tnum"],
            },
        );
        fit(&mut ui, island);
        Some((ui, Widgets { level: bar, number }))
    }

    /// The surface to show on: the one on the output of the workspace activated last, else on
    /// an output with an active workspace, else the first opened.
    fn chosen(&self, shell: &Shell) -> Option<SurfaceId> {
        let active = self.active.clone().or_else(|| {
            self.client.as_ref().and_then(|client| {
                client
                    .workspaces()
                    .into_iter()
                    .find(|w| w.active && w.output.is_some())
                    .and_then(|w| w.output)
            })
        });
        let open: Vec<SurfaceId> = shell
            .surfaces()
            .filter(|id| self.surfaces.contains_key(id))
            .collect();
        open.iter()
            .copied()
            .find(|id| active.is_some() && self.surfaces[id].output == active)
            .or_else(|| open.first().copied())
    }

    /// The surface to show on, once another output's overlay left at once: one overlay at a
    /// time (OD5).
    fn target(&mut self, shell: &mut Shell) -> Option<SurfaceId> {
        let Some(target) = self.chosen(shell) else {
            tracing::info!("no output to show the overlay on");
            return None;
        };
        let others: Vec<SurfaceId> = self
            .surfaces
            .iter()
            .filter(|(id, s)| **id != target && s.shown.is_some())
            .map(|(id, _)| *id)
            .collect();
        for id in others {
            self.hide_now(shell, id);
        }
        Some(target)
    }

    /// The widgets of a state (OD9): its icon and its label, at least [`WIDTH`] wide.
    fn build_notice(&mut self, notice: &Notice, scale: u16) -> Ui {
        let theme = theme(&self.appearance);
        let tint = theme.text;
        let mut ui = Ui::new("", theme, i18n::is_rtl());
        ui.root_role = RootRole::Status;
        ui.title = notice.text.clone();
        let island = ui.island(Ui::ROOT, false, [0.0, 0.0, RISE, 0.0]);
        ui.set_min_width(island, WIDTH);
        if let Some(image) = self.image(notice.icon, scale, tint) {
            ui.image(island, image, ICON_SIZE, "");
        }
        ui.add(island, Kind::Label(notice.text.clone()));
        ui.layout();
        ui
    }

    /// Shows a state in place of what is on screen (OD5).
    fn show_notice(&mut self, shell: &mut Shell, notice: Notice) {
        let Some(target) = self.target(shell) else {
            return;
        };
        let Some(surface) = self.surfaces.get(&target) else {
            return;
        };
        let (scale, entering) = (surface.scale, surface.shown.is_none() || surface.leaving);
        let ui = self.build_notice(&notice, scale);
        if self
            .step
            .as_ref()
            .is_some_and(|step| step.surface == target)
        {
            self.step = None;
        }
        if let Some(slot) = shell.ui_mut(target) {
            *slot = ui;
        }
        if let Some(surface) = self.surfaces.get_mut(&target) {
            surface.shown = Some(Content::Notice);
        }
        if entering {
            self.enter(shell, target);
        }
    }

    fn show(&mut self, shell: &mut Shell, level: Level) {
        let Some(target) = self.target(shell) else {
            return;
        };
        let shape = Shape::of(&level);
        let Some(surface) = self.surfaces.get(&target) else {
            return;
        };
        let (scale, was) = (surface.scale, surface.shown);
        let entering = was.is_none() || surface.leaving;
        match was {
            // The same shape: the value moves, the number and the name change in place.
            Some(Content::Level(old, widgets)) if old == shape => {
                let Some(ui) = shell.ui_mut(target) else {
                    return;
                };
                let from = ui.value(widgets.level).unwrap_or(level.percent);
                ui.set_text(widgets.number, &number(&level));
                ui.title = level.text();
                ui.layout();
                self.move_value(shell, target, widgets.level, from, level.percent);
            }
            _ => {
                let value = match was {
                    Some(Content::Level(_, w)) => shell.ui(target).and_then(|ui| ui.value(w.level)),
                    _ => None,
                }
                .unwrap_or(level.percent);
                let Some((ui, widgets)) = self.build(&level, value, scale) else {
                    return;
                };
                if let Some(slot) = shell.ui_mut(target) {
                    *slot = ui;
                }
                if let Some(surface) = self.surfaces.get_mut(&target) {
                    surface.shown = Some(Content::Level(shape, widgets));
                }
                self.move_value(shell, target, widgets.level, value, level.percent);
            }
        }
        if entering {
            self.enter(shell, target);
        }
    }

    fn enter(&mut self, shell: &mut Shell, id: SurfaceId) {
        let from = match self.surfaces.get(&id) {
            Some(surface) if surface.leaving => shell.pose(id).unwrap_or(HIDDEN),
            _ => HIDDEN,
        };
        if let Some(surface) = self.surfaces.get_mut(&id) {
            surface.leaving = false;
        }
        let steps = [
            shell.set_layer(id, &options(true)),
            shell.set_accessible(id, true),
            shell.animate(
                id,
                Motion {
                    from,
                    to: Pose::REST,
                    duration: sal::motion::NORMAL,
                    curve: Curve(sal::motion::ENTER_CURVE),
                    reduced: sal::motion::REDUCED_FADE,
                },
            ),
        ];
        for result in steps {
            if let Err(error) = result {
                tracing::error!(%error, "the overlay cannot show");
            }
        }
    }

    /// Whether the surface `id` has something on screen: a level, a state, a dialog or the
    /// pairing prompt.
    fn shows(&self, id: SurfaceId) -> bool {
        let dialogs = [
            self.dialog.as_ref().map(|(open, _)| *open),
            self.pairing.as_ref().map(|(open, _)| *open),
            self.headset_ui.as_ref().map(|(open, _)| *open),
        ];
        dialogs.contains(&Some(id)) || self.surfaces.get(&id).is_some_and(|s| s.shown.is_some())
    }

    /// Whether a dialog or the pairing prompt has the surface of its output, and the person's
    /// attention.
    fn busy(&self) -> bool {
        self.dialog.is_some() || self.pairing.is_some() || self.headset_ui.is_some()
    }

    /// Shows and reads the held notice as soon as it can be, and ends it after its own time. A
    /// dialog that covers it, or its output that leaves, makes it wait again.
    fn show_held(&mut self, shell: &mut Shell) {
        let on_screen = self.surfaces.values().any(|s| s.shown.is_some());
        let Some((notice, until)) = self.held.take() else {
            return;
        };
        let until = until.filter(|_| on_screen);
        if until.is_some_and(|until| Instant::now() >= until) {
            self.leave(shell);
            return;
        }
        if until.is_some() || self.busy() || self.chosen(shell).is_none() {
            self.held = Some((notice, until));
            return;
        }
        self.show_notice(shell, notice.clone());
        self.announce(shell, &notice.text);
        self.held = Some((notice, Instant::now().checked_add(TIMEOUT)));
        self.held_wake.set(TIMEOUT);
    }

    /// Whether the held notice is on screen, for its own time.
    fn holds(&self) -> bool {
        matches!(self.held, Some((_, Some(_))))
    }

    fn announce(&self, shell: &mut Shell, text: &str) {
        let shown = self.surfaces.iter().find(|(_, s)| s.shown.is_some());
        if let Some(ui) = shown.and_then(|(id, _)| shell.ui_mut(*id)) {
            ui.announce(text, athanor_sal::Priority::Polite);
        }
    }

    /// The timeout ended: the overlay fades out, then hides ([`Application::settled`]).
    fn leave(&mut self, shell: &mut Shell) {
        let shown: Vec<SurfaceId> = self
            .surfaces
            .iter()
            .filter(|(_, s)| s.shown.is_some() && !s.leaving)
            .map(|(id, _)| *id)
            .collect();
        for id in shown {
            if let Some(surface) = self.surfaces.get_mut(&id) {
                surface.leaving = true;
            }
            let motion = Motion {
                from: shell.pose(id).unwrap_or(Pose::REST),
                to: HIDDEN,
                duration: sal::motion::NORMAL.mul_f32(sal::motion::EXIT_RATIO),
                curve: Curve(sal::motion::CURVE),
                reduced: sal::motion::REDUCED_FADE,
            };
            if let Err(error) = shell.animate(id, motion) {
                tracing::error!(%error, "the overlay cannot leave; it hides at once");
                self.hide_now(shell, id);
            }
        }
    }

    fn hide_now(&mut self, shell: &mut Shell, id: SurfaceId) {
        if let Some(surface) = self.surfaces.get_mut(&id) {
            surface.shown = None;
            surface.leaving = false;
        }
        if self.step.as_ref().is_some_and(|step| step.surface == id) {
            self.step = None;
        }
        if let Some(ui) = shell.ui_mut(id) {
            *ui = hidden(&self.appearance);
        }
        // A fade still under way would go on over what the surface shows next.
        let still = Motion {
            from: Pose::REST,
            to: Pose::REST,
            duration: Duration::ZERO,
            curve: Curve(sal::motion::CURVE),
            reduced: Duration::ZERO,
        };
        for result in [
            shell.animate(id, still),
            shell.set_layer(id, &options(false)),
            shell.set_accessible(id, false),
        ] {
            if let Err(error) = result {
                tracing::error!(%error, "the overlay cannot hide");
            }
        }
    }

    /// The bar moves from `from` to `to` in the visual language's 100 ms step, or takes `to` at
    /// once with reduced motion (OD10).
    fn move_value(
        &mut self,
        shell: &mut Shell,
        id: SurfaceId,
        level: WidgetId,
        from: f64,
        to: f64,
    ) {
        if shell.reduced_motion() || from == to {
            self.step = None;
            if let Some(ui) = shell.ui_mut(id) {
                ui.set_level(level, to);
            }
            return;
        }
        self.step = Some(Step {
            surface: id,
            from,
            to,
            start: Instant::now(),
        });
        if self.timer.is_none() {
            // ponytail: a GLib timer, not the surface's frame callbacks, which Sal does not
            // offer an application; a widget motion in Sal replaces it.
            self.timer = Some(glib::timeout_add_local(FRAME, || {
                glib::ControlFlow::Continue
            }));
        }
    }

    fn draw_step(&mut self, shell: &mut Shell) {
        let Some(step) = &self.step else {
            if let Some(timer) = self.timer.take() {
                timer.remove();
            }
            return;
        };
        let Some(Content::Level(_, widgets)) =
            self.surfaces.get(&step.surface).and_then(|s| s.shown)
        else {
            self.step = None;
            return;
        };
        let t = (step.start.elapsed().as_secs_f32() / sal::motion::FAST.as_secs_f32()).min(1.0);
        let value = step.from + (step.to - step.from) * f64::from(Curve(sal::motion::CURVE).at(t));
        if let Some(ui) = shell.ui_mut(step.surface) {
            ui.set_level(widgets.level, value);
        }
        if t >= 1.0 {
            self.step = None;
        }
    }

    fn appearance(&mut self, shell: &mut Shell, appearance: Appearance) {
        shell.set_reduced_motion(!appearance.animations);
        if appearance == self.appearance {
            return;
        }
        self.appearance = appearance;
        self.images.clear();
        // Every window on screen, dialogs and numbers included, takes the new colours and font
        // at once; an overlay's icon follows at its next key.
        let windows = self.surfaces.keys().map(|id| (*id, false));
        for (id, number) in windows.chain(self.numbers.values().map(|id| (*id, true))) {
            if let Some(ui) = shell.ui_mut(id) {
                restyle(ui, &appearance, number);
            }
        }
    }
}

impl Application for Osd {
    fn output(&mut self, _output: &OutputInfo) -> Option<(Ui, LayerOptions)> {
        Some((hidden(&self.appearance), options(false)))
    }

    fn output_changed(&mut self, shell: &mut Shell, surface: SurfaceId, output: &OutputInfo) {
        if self.surfaces.is_empty() {
            shell.set_reduced_motion(!self.appearance.animations);
        }
        let entry = self.surfaces.entry(surface).or_default();
        entry.output = output.name.clone();
        let scale = output.scale_factor.clamp(1, 16) as u16;
        if entry.scale != scale && entry.shown.is_some() {
            // Its icon is drawn again at the new scale with the next key.
            tracing::info!(scale, "the overlay's output changed its scale");
        }
        entry.scale = scale;
        let shows = self.shows(surface);
        if let Err(error) = shell.set_accessible(surface, shows) {
            tracing::warn!(%error, "the overlay's surface stays in the accessibility tree");
        }
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if let Some((_, choices)) = self
            .headset_ui
            .as_ref()
            .filter(|(open, _)| *open == surface)
        {
            let (apply, cancel) = (choices.apply, choices.cancel);
            self.headset_input(Instant::now());
            match event {
                Event::Clicked(id) if id == apply => {
                    if let Some(choice) = self.headset_choice(shell) {
                        self.answer_headset(shell, Reply::Apply(choice));
                    }
                }
                Event::Clicked(id) if id == cancel => self.answer_headset(shell, Reply::Cancel),
                _ => {}
            }
            return;
        }
        if let Some((_, prompt)) = self.pairing.as_ref().filter(|(open, _)| *open == surface) {
            if let Event::Clicked(id) = event {
                if id == prompt.cancel || Some(id) == prompt.confirm {
                    self.answer_pairing(prompt.id, Some(id) == prompt.confirm);
                }
            }
            return;
        }
        let Some((_, open)) = self.dialog.as_ref().filter(|(open, _)| *open == surface) else {
            return;
        };
        if let Event::Clicked(id) = event {
            let answer = if id == open.confirm {
                Answer::Confirm
            } else if Some(id) == open.firmware {
                Answer::Firmware
            } else {
                Answer::Cancel
            };
            self.answer(open.id, answer);
        }
    }

    /// Escape closes the dialog without a call (OD18, S5), and answers the pairing prompt no
    /// once the person gave it the keyboard (OD20). On the headset dialog Escape closes it
    /// without a call, and Enter on a choice applies the chosen one (OD19).
    fn key(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        pressed: &Key,
        _modifiers: KeyModifiers,
    ) -> bool {
        if let Some((_, choices)) = self
            .headset_ui
            .as_ref()
            .filter(|(open, _)| *open == surface)
        {
            let radios = [choices.headphones, choices.headset];
            let on_choice = shell
                .ui(surface)
                .and_then(Ui::focus)
                .is_some_and(|focus| radios.contains(&focus));
            self.headset_input(Instant::now());
            match pressed {
                Key::Escape => self.answer_headset(shell, Reply::Cancel),
                Key::Enter if on_choice => {
                    if let Some(choice) = self.headset_choice(shell) {
                        self.answer_headset(shell, Reply::Apply(choice));
                    }
                }
                _ => return false,
            }
            return true;
        }
        let pairing = self.pairing.as_ref().filter(|(open, _)| *open == surface);
        if let (Key::Escape, Some((_, prompt))) = (pressed, pairing) {
            self.answer_pairing(prompt.id, false);
            return true;
        }
        match (pressed, self.dialog.as_ref()) {
            (Key::Escape, Some((open, buttons))) if *open == surface => {
                self.answer(buttons.id, Answer::Cancel);
                true
            }
            _ => false,
        }
    }

    fn turn(&mut self, shell: &mut Shell) {
        if self.client.as_ref().is_some_and(Client::is_closed) {
            tracing::warn!("the compositor client closed; the overlay shows on the first output");
            self.client = None;
        }
        self.probe.turn(shell);
        self.say_answered();
        let inputs = std::mem::take(&mut *self.inputs.borrow_mut());
        let mut calls = Vec::new();
        for input in inputs {
            match input {
                Input::Identify(call) => calls.push(call),
                Input::View(View::Notice(notice)) if notice.topic == Topic::NotEnded => {
                    self.held = Some((notice, None));
                }
                Input::View(_) if self.busy() => {}
                Input::View(View::Hide | View::Announce(_)) if self.holds() => {}
                Input::Headset(card) => self.show_headset(shell, card),
                // The end-of-session dialog and the pairing prompt take the surface: the headset
                // dialog closes without a call.
                Input::Dialog(Some(_), _) | Input::Pairing(Some(_))
                    if self.headset_ui.is_some() =>
                {
                    self.answer_headset(shell, Reply::Cancel);
                    match input {
                        Input::Dialog(Some(view), announce) => {
                            self.show_dialog(shell, &view, announce)
                        }
                        Input::Pairing(Some(view)) => self.show_pairing(shell, &view),
                        _ => {}
                    }
                }
                Input::Dialog(Some(view), announce) => {
                    // The end-of-session dialog takes the surface: the prompt is answered no.
                    if let Some((surface, prompt)) = self.pairing.take() {
                        self.answer_pairing(prompt.id, false);
                        self.hide_now(shell, surface);
                    }
                    self.show_dialog(shell, &view, announce)
                }
                Input::Pairing(Some(view)) => self.show_pairing(shell, &view),
                Input::Pairing(None) => self.close_pairing(shell),
                Input::Dialog(None, _) => self.close_dialog(shell),
                Input::View(View::Show(level)) => {
                    self.held.take_if(|(_, until)| until.is_some());
                    self.show(shell, level);
                }
                Input::View(View::Notice(notice)) => {
                    self.held.take_if(|(_, until)| until.is_some());
                    self.show_notice(shell, notice);
                }
                Input::View(View::Hide) => self.leave(shell),
                Input::View(View::Announce(text)) => self.announce(shell, &text),
                Input::Fail(error) => shell.fail(error.into()),
                Input::Appearance(appearance) => self.appearance(shell, appearance),
                Input::Active(output) => self.active = Some(output),
            }
        }
        if self.headset.expire(Instant::now()) {
            tracing::info!("the headset dialog had no answer for 60 s; nothing is applied");
            self.answer_headset(shell, Reply::Cancel);
        }
        self.show_held(shell);
        self.identify_turn(shell, calls);
        self.draw_step(shell);
    }

    fn settled(&mut self, shell: &mut Shell, surface: SurfaceId) {
        if self.surfaces.get(&surface).is_some_and(|s| s.leaving) {
            self.hide_now(shell, surface);
        }
    }

    fn drawn(&mut self, shell: &mut Shell, surface: SurfaceId) {
        if self.probe.drawn(shell, surface) {
            self.say_answered();
        }
    }

    fn output_left(&mut self, _shell: &mut Shell, _output: &OutputInfo) {
        self.probe.output_left();
    }

    fn closed(&mut self, shell: &mut Shell, surface: SurfaceId) {
        self.probe.closed(shell, surface);
        self.say_answered();
        self.surfaces.remove(&surface);
        if let Some(output) = self
            .numbers
            .iter()
            .find(|(_, id)| **id == surface)
            .map(|(output, _)| output.clone())
        {
            tracing::warn!(
                output,
                "an output's number was closed; it shows nothing there"
            );
            self.numbers.remove(&output);
            self.refused.insert(output);
        }
        if let Some((_, buttons)) = self.dialog.take_if(|(open, _)| *open == surface) {
            // Its output left: the dialog is cancelled, so nothing acts unseen.
            self.answer(buttons.id, Answer::Cancel);
        }
        if let Some((_, prompt)) = self.pairing.take_if(|(open, _)| *open == surface) {
            // Its output left: the prompt is answered no, so nothing pairs unseen.
            self.answer_pairing(prompt.id, false);
        }
        if self
            .headset_ui
            .take_if(|(open, _)| *open == surface)
            .is_some()
        {
            // Its output left: nothing is applied unseen.
            self.headset.answer(Reply::Cancel);
        }
    }
}

/// Hands `event` to the keys' core without waiting: the main thread never blocks on it, and a
/// core that is behind loses the event, which only shows a notice.
fn forward(core: &Sender<Compositor>, event: Compositor) {
    match core.try_send(event) {
        Ok(()) => {}
        Err(TrySendError::Full(event)) => {
            tracing::warn!(
                ?event,
                "the keys' core is behind; a compositor event is dropped"
            );
        }
        Err(TrySendError::Closed(_)) => {
            tracing::error!("the keys' core stopped; the compositor's events are lost");
        }
    }
}

/// Faded out, and lowered by the rise.
const HIDDEN: Pose = Pose {
    opacity: 0.0,
    offset: (0.0, RISE),
};

/// The surface shown or hidden (OD7, OD8): at the bottom, centred, on the overlay layer
/// above everything, with its fill [`MARGIN`] from the edge; or 1×1 on the background layer.
/// Never the keyboard, never the pointer, and no exclusive zone.
fn options(shown: bool) -> LayerOptions {
    let mut options = LayerOptions::new(if shown {
        Layer::Overlay
    } else {
        Layer::Background
    });
    options.namespace = NAMESPACE.to_owned();
    options.anchor = Anchor::BOTTOM;
    options.margin = [0, 0, if shown { MARGIN - RISE as i32 } else { 0 }, 0];
    options.exclusive_zone = 0;
    options.keyboard = KeyboardInteractivity::None;
    options.input_region = Some(Vec::new());
    options
}

/// The dialog's surface (OD18): centred on the output, on the overlay layer, with the keyboard
/// while it is open and the pointer over all of it.
fn dialog_options() -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = NAMESPACE.to_owned();
    options.anchor = Anchor::empty();
    options.exclusive_zone = 0;
    options.keyboard = KeyboardInteractivity::Exclusive;
    options.input_region = None;
    options
}

/// The pairing prompt's surface (OD20): centred on the output, on the overlay layer, with the
/// pointer over all of it. It takes the keyboard only when the person gives it, by a press on
/// it or the compositor's focus, never when it appears, so a stray keystroke cannot answer it.
fn pairing_options() -> LayerOptions {
    let mut options = dialog_options();
    options.keyboard = KeyboardInteractivity::OnDemand;
    options
}

/// The pairing prompt's widgets: the question, the digits or the code, what to check or do on
/// the device, then Cancel and Pair. An `alert-dialog` named by its question (OD20), drawn as
/// the dialogs of OD18.
fn pairing_ui(appearance: &Appearance, view: &PairingView) -> (Ui, Prompt) {
    let mut theme = theme(appearance);
    theme.island_padding = DIALOG_PADDING;
    let mut ui = Ui::new("", theme, i18n::is_rtl());
    ui.root_role = RootRole::AlertDialog;
    ui.title = view.question.clone();
    let island = ui.island(Ui::ROOT, true, [0.0; 4]);
    ui.set_min_width(island, WIDTH);
    ui.add(island, Kind::Label(view.question.clone()));
    if let Some(code) = &view.code {
        let label = ui.add(island, Kind::Label(code.clone()));
        ui.set_text_style(
            label,
            TextStyle {
                scale: sal::size::TITLE_3.scale,
                weight: sal::size::TITLE_3.weight,
                features: vec![*b"tnum"],
            },
        );
    }
    if let Some(note) = &view.note {
        ui.add(island, Kind::Label(note.clone()));
    }
    let row = ui.add(island, Kind::Row);
    let cancel = ui.add(row, Kind::Button(view.cancel.clone()));
    let confirm = view
        .confirm
        .as_ref()
        .map(|text| ui.add(row, Kind::Button(text.clone())));
    ui.layout();
    (
        ui,
        Prompt {
            id: view.id,
            cancel,
            confirm,
        },
    )
}

/// The dialog's widgets: the question, the countdown or the inhibitors that stop it, then
/// Cancel, the firmware setup when offered, and the confirming button. An `alert-dialog` named
/// by its question (OD11, S2), in the panel's radius with a 24 px padding (OD18).
fn dialog_ui(appearance: &Appearance, view: &DialogView) -> (Ui, Buttons) {
    let mut theme = theme(appearance);
    theme.island_padding = DIALOG_PADDING;
    let mut ui = Ui::new("", theme, i18n::is_rtl());
    ui.root_role = RootRole::AlertDialog;
    ui.title = view.question.clone();
    let island = ui.island(Ui::ROOT, true, [0.0; 4]);
    ui.set_min_width(island, WIDTH);
    ui.add(island, Kind::Label(view.question.clone()));
    if let Some(countdown) = &view.countdown {
        let label = ui.add(island, Kind::Label(countdown.clone()));
        // Its text changes each second, and the buttons beside it stay the same.
        ui.set_key(label, "countdown");
        ui.set_text_style(
            label,
            TextStyle {
                scale: sal::size::BODY.scale,
                weight: sal::size::BODY.weight,
                features: vec![*b"tnum"],
            },
        );
    }
    for blocker in &view.blockers {
        ui.add(island, Kind::Label(blocker.clone()));
    }
    let row = ui.add(island, Kind::Row);
    let cancel = ui.add(row, Kind::Button(view.cancel.clone()));
    let firmware = view
        .firmware
        .as_ref()
        .map(|text| ui.add(row, Kind::Button(text.clone())));
    let confirm = ui.add(row, Kind::Button(view.confirm.clone()));
    ui.layout();
    (
        ui,
        Buttons {
            id: view.id,
            confirms: (
                view.ask,
                view.blockers.clone(),
                view.confirm.clone(),
                view.firmware.clone(),
            ),
            cancel,
            confirm,
            firmware,
        },
    )
}

/// Focuses `ui`, the dialog drawn anew, on the button that gives the answer the focus of
/// `shown` gave, or on Cancel, and carries a press or a Space under way to that button.
fn carry_dialog(shown: Option<(&Ui, &Buttons)>, ui: &mut Ui, new: &Buttons) {
    let kept = shown.and_then(|(shown, buttons)| {
        let focus = shown.focus()?;
        // Another action, another blocker or another label makes another button.
        let unchanged = buttons.confirms == new.confirms;
        let same = if Some(focus) == buttons.firmware {
            new.firmware.filter(|_| unchanged)
        } else if focus == buttons.confirm {
            unchanged.then_some(new.confirm)
        } else {
            Some(new.cancel)
        };
        same.map(|id| (shown, id))
    });
    match kept {
        Some((shown, id)) => {
            ui.carry_focus(shown, Some(id));
            ui.carry_press(shown);
        }
        // A press on a button that is gone lands nowhere.
        None => ui.set_focus(Some(new.cancel)),
    }
}

/// The headset dialog's widgets (OD19): the question, the two choices of one radio group,
/// Headphones chosen, then Cancel and Apply. An `alert-dialog` named by its question, drawn as
/// the dialogs of OD18.
fn headset_ui(appearance: &Appearance, view: &HeadsetView) -> (Ui, Choices) {
    let mut theme = theme(appearance);
    theme.island_padding = DIALOG_PADDING;
    let mut ui = Ui::new("", theme, i18n::is_rtl());
    ui.root_role = RootRole::AlertDialog;
    ui.title = view.question.clone();
    let island = ui.island(Ui::ROOT, true, [0.0; 4]);
    ui.set_min_width(island, WIDTH);
    ui.add(island, Kind::Label(view.question.clone()));
    let group = ui.add(island, Kind::Column);
    let headphones = ui.radio(group, &view.headphones, true);
    let headset = ui.radio(group, &view.headset, false);
    let row = ui.add(island, Kind::Row);
    let cancel = ui.add(row, Kind::Button(view.cancel.clone()));
    let apply = ui.add(row, Kind::Button(view.apply.clone()));
    ui.layout();
    (
        ui,
        Choices {
            headphones,
            headset,
            cancel,
            apply,
        },
    )
}

/// An output's number shown or hidden (OD19): at the top, centred, [`NUMBER_MARGIN`] from the
/// edge on the overlay layer, over any bar or dock; or 1×1 on the background layer. Never the
/// keyboard, never the pointer.
fn number_options(shown: bool) -> LayerOptions {
    let mut options = LayerOptions::new(if shown {
        Layer::Overlay
    } else {
        Layer::Background
    });
    options.namespace = NAMESPACE.to_owned();
    options.anchor = Anchor::TOP;
    options.margin = [if shown { NUMBER_MARGIN } else { 0 }, 0, 0, 0];
    options.exclusive_zone = -1;
    options.keyboard = KeyboardInteractivity::None;
    options.input_region = Some(Vec::new());
    options
}

/// An output's number (OD19): the numeral in the on-accent colour at the display size with
/// tabular figures, on an accent square in the panel radius, a status named "Display 2".
fn number_ui(appearance: &Appearance, number: u32) -> Ui {
    let mut theme = theme(appearance);
    number_colours(&mut theme, appearance);
    let mut ui = Ui::new("", theme, i18n::is_rtl());
    ui.root_role = RootRole::Status;
    let numeral = number.to_string();
    ui.title = tr_with("Display {number}", "number", &numeral);
    let island = ui.island(Ui::ROOT, true, [0.0; 4]);
    // ponytail: Sal gives a widget a minimum width and none for its height, so the island is
    // 96 px wide and as tall as the numeral and its padding; step 5's measurement settles it.
    ui.set_min_width(island, NUMBER_SIDE);
    let label = ui.add(island, Kind::Label(numeral));
    ui.set_text_style(
        label,
        TextStyle {
            scale: sal::size::DISPLAY.scale,
            weight: sal::size::DISPLAY.weight,
            features: vec![*b"tnum"],
        },
    );
    ui.layout();
    ui
}

/// Draws an open window again in `appearance`: the measures its builder set stay, and the
/// colours of an output's `number` stay the accent's.
fn restyle(ui: &mut Ui, appearance: &Appearance, number: bool) {
    let mut new = theme(appearance);
    new.island_padding = ui.theme.island_padding;
    new.field_width = ui.theme.field_width;
    if number {
        number_colours(&mut new, appearance);
    }
    ui.theme = new;
    ui.layout();
}

fn number_colours(theme: &mut Theme, appearance: &Appearance) {
    let palette = sal::palette(appearance);
    theme.island = Rgba(palette.acc);
    theme.text = Rgba(palette.acc_ink);
}

/// A pending turn of the loop, for the headset dialog's idle time or a held notice's: one at
/// most each.
#[derive(Default)]
struct Wake(Rc<Cell<Option<glib::SourceId>>>);

impl Wake {
    fn set(&mut self, after: Duration) {
        self.cancel();
        let pending = self.0.clone();
        self.0
            .set(Some(glib::timeout_add_local_once(after, move || {
                pending.set(None)
            })));
    }

    fn cancel(&mut self) {
        if let Some(timer) = self.0.take() {
            timer.remove();
        }
    }
}

/// A hidden surface's widgets: none, 1×1.
fn hidden(appearance: &Appearance) -> Ui {
    let mut ui = Ui::new("", theme(appearance), i18n::is_rtl());
    ui.root_role = RootRole::Status;
    ui.min_width = 1.0;
    ui.min_height = 1.0;
    ui
}

/// The number, padded to three figures with figure spaces so that the fill keeps its width.
fn number(level: &Level) -> String {
    format!("{:\u{2007}>3}", level.number())
}

/// The bar takes the fill to [`WIDTH`], and never shrinks below [`BAR_MIN`]: large text makes
/// the fill wider instead (OD11).
fn fit(ui: &mut Ui, island: WidgetId) {
    ui.layout();
    if let Some(fill) = ui.island_fill(island) {
        let bar = (ui.theme.field_width + WIDTH - fill.w).max(BAR_MIN);
        if bar != ui.theme.field_width {
            ui.theme.field_width = bar;
            ui.layout();
        }
    }
}

/// The overlay's colours and measures from the toolkit's tokens (OD10, VL10): the shell's
/// neutral surface, the ink, the accent's foreground for the bar and the warning colour
/// beyond 100 %, the panel radius, an 18 px padding and the system font's size (VL6).
fn theme(appearance: &Appearance) -> Theme {
    let palette = sal::palette(appearance);
    let mut theme = Theme::default();
    theme.background = Rgba([0, 0, 0, 0]);
    theme.surface = Rgba(palette.surf);
    theme.text = Rgba(palette.ink);
    theme.accent = Rgba(palette.acc_fg);
    theme.on_accent = Rgba(palette.acc_ink);
    theme.border = Rgba(palette.line);
    theme.warning = Rgba(palette.warn);
    theme.focus = Rgba(palette.acc_fg);
    theme.font_size = appearance.font_size;
    theme.margin = 0.0;
    theme.gap = sal::space::M;
    theme.island = Rgba(palette.surf);
    theme.island_radius = sal::radius::PANEL;
    theme.island_padding = sal::space::L;
    theme
}

#[cfg(test)]
mod tests {
    use super::*;
    use athanor_osd::logic::AIRPLANE_ICON;
    use athanor_sal::PointerButton;

    fn unasked() -> (LayerProbe, watch::Sender<bool>) {
        let probe = LayerProbe::new(Layer::Overlay, "a-probe", || {});
        (probe, watch::Sender::new(false))
    }

    fn level(percent: f64, max: f64) -> Level {
        Level {
            source: Source::Output,
            percent,
            muted: false,
            max,
            icon: "audio-volume-high-symbolic",
        }
    }

    #[test]
    fn hidden_takes_nothing_and_shown_floats_above_everything() {
        for shown in [false, true] {
            let options = options(shown);
            assert_eq!(options.keyboard, KeyboardInteractivity::None);
            assert_eq!(
                options.input_region,
                Some(Vec::new()),
                "clicks pass through"
            );
            assert_eq!(options.exclusive_zone, 0);
            assert_eq!(options.anchor, Anchor::BOTTOM, "centred along the bottom");
        }
        assert_eq!(options(true).layer, Layer::Overlay);
        assert_eq!(options(false).layer, Layer::Background);
        assert_eq!(
            options(true).margin[2] as f32 + RISE,
            MARGIN as f32,
            "48 px to the fill"
        );
    }

    #[test]
    fn the_number_keeps_three_figures() {
        assert_eq!(number(&level(5.0, 100.0)), "\u{2007}\u{2007}5");
        assert_eq!(number(&level(45.0, 100.0)), "\u{2007}45");
        assert_eq!(number(&level(130.0, 150.0)), "130");
    }

    #[test]
    fn a_level_fills_300_px_with_room_to_rise() {
        let mut osd_ui = Ui::new("", theme(&Appearance::default()), false);
        let island = osd_ui.island(Ui::ROOT, false, [0.0, 0.0, RISE, 0.0]);
        osd_ui.level(island, "Volume", 45.0, CEILING, 100.0);
        osd_ui.add(island, Kind::Label(number(&level(45.0, 100.0))));
        fit(&mut osd_ui, island);
        let fill = osd_ui
            .island_fill(island)
            .map(|fill| (fill.w.round(), fill.bottom()));
        let (_, height) = osd_ui.size();
        assert_eq!(fill.map(|f| f.0), Some(WIDTH));
        assert!(
            fill.is_some_and(|f| height - f.1 >= RISE - 0.5),
            "{fill:?} in {height}"
        );
    }

    #[test]
    fn a_state_is_its_icon_and_label_at_least_300_px_wide_and_named_by_its_text() {
        let (core, _events) = tokio::sync::mpsc::channel(1);
        let (answers, _answered) = tokio::sync::mpsc::channel(1);
        let (paired, _pairing) = tokio::sync::mpsc::channel(1);
        let (audio, _commands) = tokio::sync::mpsc::unbounded_channel();
        let inputs = Rc::new(RefCell::new(Vec::new()));
        let mut osd = Osd::new(inputs, None, core, answers, paired, audio, unasked());
        let notice = Notice {
            topic: Topic::Airplane,
            icon: AIRPLANE_ICON,
            text: "Airplane mode on".into(),
        };
        let ui = osd.build_notice(&notice, 1);
        assert_eq!(ui.title, "Airplane mode on");
        assert_eq!(ui.root_role, RootRole::Status);
        let (width, height) = ui.size();
        assert!(width >= WIDTH, "{width}");
        assert!(height >= RISE, "{height}");
    }

    #[test]
    fn a_dialog_is_a_centred_alert_dialog_named_by_its_question_that_takes_the_keyboard() {
        let options = dialog_options();
        assert_eq!(options.layer, Layer::Overlay);
        assert_eq!(options.anchor, Anchor::empty(), "centred");
        assert_eq!(options.keyboard, KeyboardInteractivity::Exclusive);
        let view = DialogView {
            id: 0,
            ask: athanor_osd::dialog::Ask::Restart,
            question: "Restart now?".into(),
            confirm: "Restart".into(),
            firmware: Some("Restart to Firmware Setup".into()),
            cancel: "Cancel".into(),
            countdown: Some("Restarting in 60 seconds".into()),
            blockers: Vec::new(),
        };
        let (ui, open) = dialog_ui(&Appearance::default(), &view);
        assert_eq!(ui.root_role, RootRole::AlertDialog);
        assert_eq!(ui.title, "Restart now?");
        assert!(open.firmware.is_some());
        assert_ne!(open.cancel, open.confirm);
        assert!(ui.size().0 >= WIDTH);
    }

    fn power_off(seconds: u64, firmware: bool) -> DialogView {
        DialogView {
            id: 0,
            ask: athanor_osd::dialog::Ask::PowerOff,
            question: "Shut down now?".into(),
            confirm: "Shut Down".into(),
            firmware: firmware.then(|| "Restart to Firmware Setup".into()),
            cancel: "Cancel".into(),
            countdown: Some(format!("Shutting down in {seconds} seconds")),
            blockers: Vec::new(),
        }
    }

    /// The overlay on a compositor: `step` runs at each turn of the loop, and ends it.
    struct Scene<F> {
        osd: Osd,
        step: F,
        until: Instant,
    }

    impl<F: FnMut(&mut Osd, &mut Shell, SurfaceId) -> bool> Application for Scene<F> {
        fn output(&mut self, output: &OutputInfo) -> Option<(Ui, LayerOptions)> {
            self.osd.output(output)
        }

        fn output_changed(&mut self, shell: &mut Shell, id: SurfaceId, output: &OutputInfo) {
            self.osd.output_changed(shell, id, output);
        }

        fn event(&mut self, shell: &mut Shell, id: SurfaceId, event: Event) {
            self.osd.event(shell, id, event);
        }

        fn turn(&mut self, shell: &mut Shell) {
            assert!(Instant::now() < self.until, "the scene does not end");
            self.osd.turn(shell);
            if let Some(id) = self.osd.chosen(shell) {
                if (self.step)(&mut self.osd, shell, id) {
                    shell.quit();
                }
            }
        }

        fn settled(&mut self, shell: &mut Shell, id: SurfaceId) {
            self.osd.settled(shell, id);
        }
    }

    fn play(step: impl FnMut(&mut Osd, &mut Shell, SurfaceId) -> bool + 'static) {
        let (core, _events) = tokio::sync::mpsc::channel(1);
        let (answers, _answered) = tokio::sync::mpsc::channel(1);
        let (paired, _pairing) = tokio::sync::mpsc::channel(1);
        let (audio, _commands) = tokio::sync::mpsc::unbounded_channel();
        let inputs = Rc::new(RefCell::new(Vec::new()));
        let osd = Osd::new(inputs, None, core, answers, paired, audio, unasked());
        let until = Instant::now() + Duration::from_secs(10);
        let ticks = glib::timeout_add(FRAME, || glib::ControlFlow::Continue);
        let glib = athanor_sulphur_client::glib_loop::GlibSource::new().expect("GLib's loop");
        athanor_sal::driver::run_with(Scene { osd, step, until }, glib).expect("a compositor");
        ticks.remove();
    }

    #[test]
    #[ignore = "needs a compositor: run it with forge/test/shell/with-display.sh"]
    fn a_dialog_over_a_fading_overlay_stays_opaque() {
        let fade = Duration::from_millis(500);
        let (mut at, mut step) = (Instant::now(), 0);
        play(move |osd, shell, id| {
            match step {
                0 => osd.show(shell, level(45.0, 100.0)),
                1 if at.elapsed() > fade => {
                    osd.leave(shell);
                    osd.show_dialog(shell, &power_off(10, false), None);
                }
                2 if at.elapsed() > fade => {
                    assert_eq!(shell.pose(id), Some(Pose::REST));
                    return true;
                }
                _ => return false,
            }
            (at, step) = (Instant::now(), step + 1);
            false
        });
    }

    #[test]
    #[ignore = "needs a compositor: run it with forge/test/shell/with-display.sh"]
    fn a_surface_with_a_dialog_on_it_shows_something() {
        play(|osd, shell, id| {
            assert!(!osd.shows(id), "hidden");
            osd.show(shell, level(45.0, 100.0));
            assert!(osd.shows(id), "a level");
            osd.show_headset(shell, 3);
            assert!(osd.shows(id), "the headset dialog");
            osd.answer_headset(shell, Reply::Cancel);
            assert!(!osd.shows(id), "the headset dialog closed");
            let prompt = PairingView {
                id: 1,
                question: "Pair with Headset?".into(),
                code: None,
                note: None,
                confirm: Some("Pair".into()),
                cancel: "Cancel".into(),
            };
            osd.show_pairing(shell, &prompt);
            assert!(osd.shows(id), "the pairing prompt");
            osd.close_pairing(shell);
            osd.show_dialog(shell, &power_off(10, false), None);
            assert!(osd.shows(id), "the end-of-session dialog");
            osd.close_dialog(shell);
            assert!(!osd.shows(id), "every dialog closed");
            true
        });
    }

    fn failed(text: &str) -> View {
        View::Notice(Notice {
            topic: Topic::NotEnded,
            icon: "dialog-error-symbolic",
            text: text.into(),
        })
    }

    /// Whether the overlay shows `text` and reads it.
    fn says(osd: &Osd, shell: &Shell, id: SurfaceId, text: &str) -> bool {
        let ui = shell.ui(id).expect("the overlay");
        let read = ui.announcement().map(|(text, _)| text);
        osd.surfaces[&id].shown.is_some() && ui.title == text && read == Some(text)
    }

    #[test]
    #[ignore = "needs a compositor: run it with forge/test/shell/with-display.sh"]
    fn a_session_that_did_not_end_is_said_once_there_is_an_output() {
        let mut turned = false;
        play(move |osd, shell, id| {
            if !turned {
                turned = true;
                let outputs = std::mem::take(&mut osd.surfaces);
                osd.inputs.borrow_mut().push(Input::View(failed("late")));
                osd.turn(shell);
                osd.surfaces = outputs;
                return false;
            }
            assert!(says(osd, shell, id, "late"), "it waited for the output");
            true
        });
    }

    /// The notice a dialog covers comes back, for its whole time.
    #[test]
    #[ignore = "needs a compositor: run it with forge/test/shell/with-display.sh"]
    fn a_dialog_over_a_session_that_did_not_end_only_delays_it() {
        let (mut at, mut step) = (Instant::now(), 0);
        play(move |osd, shell, id| {
            match step {
                0 => osd.inputs.borrow_mut().push(Input::View(failed("said"))),
                1 => {
                    assert!(osd.surfaces[&id].shown.is_some());
                    osd.show_headset(shell, 3);
                }
                2 => osd.answer_headset(shell, Reply::Cancel),
                3 => {
                    assert!(says(osd, shell, id, "said"), "it came back");
                    at = Instant::now();
                }
                4 if osd.surfaces[&id].shown.is_none() => {
                    assert!(at.elapsed() + FRAME * 4 >= TIMEOUT, "its whole time");
                    return true;
                }
                _ => return false,
            }
            step += 1;
            false
        });
    }

    /// Only the last word of a session that did not end waits for the dialog, and it then stays
    /// its own two seconds, whatever the core asks of the notice it sent before.
    #[test]
    #[ignore = "needs a compositor: run it with forge/test/shell/with-display.sh"]
    fn a_session_that_did_not_end_is_said_once_the_dialog_closes() {
        let view = |osd: &Osd, view| osd.inputs.borrow_mut().push(Input::View(view));
        let (mut at, mut step) = (Instant::now(), 0);
        play(move |osd, shell, id| {
            let shown = osd.surfaces[&id].shown.is_some();
            match step {
                0 => {
                    osd.show_headset(shell, 3);
                    view(osd, failed("first"));
                    view(osd, failed("last"));
                    view(osd, View::Show(level(45.0, 100.0)));
                }
                1 => {
                    assert!(!shown, "the dialog keeps the surface");
                    osd.answer_headset(shell, Reply::Cancel);
                }
                2 => {
                    let ui = shell.ui(id).expect("the overlay");
                    assert!(shown && ui.title == "last", "shown: {}", ui.title);
                    assert_eq!(ui.announcement().map(|(text, _)| text), Some("last"));
                    view(osd, View::Announce("late".into()));
                    view(osd, View::Hide);
                    at = Instant::now();
                }
                3 => {
                    let ui = shell.ui(id).expect("the overlay");
                    assert_ne!(ui.announcement().map(|(text, _)| text), Some("late"));
                    assert!(!osd.surfaces[&id].leaving, "the core's time is not its own");
                }
                4 if !shown => {
                    assert!(at.elapsed() + FRAME * 4 >= TIMEOUT, "its own time");
                    return true;
                }
                _ => return false,
            }
            step += 1;
            false
        });
    }

    fn centre(ui: &Ui, id: WidgetId) -> (f32, f32) {
        let r = ui.widget(id).rect;
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    /// M25f: the countdown draws the dialog anew each second, under a pointer that may be
    /// pressed.
    #[test]
    fn a_press_across_the_second_clicks_its_button_once_and_no_other() {
        let appearance = Appearance::default();
        let (mut shown, open) = dialog_ui(&appearance, &power_off(10, true));
        let (x, y) = centre(&shown, open.confirm);
        shown.pointer_press(x, y, PointerButton::Primary);
        let (mut drawn, buttons) = dialog_ui(&appearance, &power_off(9, true));
        carry_dialog(Some((&shown, &open)), &mut drawn, &buttons);
        let (x, y) = centre(&drawn, buttons.confirm);
        let release = drawn.pointer_release(x, y, PointerButton::Primary);
        assert_eq!(release, Some(Event::Clicked(buttons.confirm)));
        assert_eq!(drawn.pointer_release(x, y, PointerButton::Primary), None);

        // The pressed button is gone: the press clicks nothing, Cancel least of all.
        let (mut shown, open) = dialog_ui(&appearance, &power_off(10, true));
        let gone = open.firmware.expect("offered");
        let (x, y) = centre(&shown, gone);
        shown.pointer_press(x, y, PointerButton::Primary);
        let (mut drawn, buttons) = dialog_ui(&appearance, &power_off(9, false));
        carry_dialog(Some((&shown, &open)), &mut drawn, &buttons);
        let (x, y) = centre(&drawn, buttons.cancel);
        assert_eq!(drawn.pointer_release(x, y, PointerButton::Primary), None);

        // Another action was asked for meanwhile: the press does not confirm it.
        let (mut shown, open) = dialog_ui(&appearance, &power_off(10, true));
        let (x, y) = centre(&shown, open.confirm);
        shown.pointer_press(x, y, PointerButton::Primary);
        let restart = DialogView {
            ask: athanor_osd::dialog::Ask::Restart,
            ..power_off(60, true)
        };
        let (mut drawn, buttons) = dialog_ui(&appearance, &restart);
        carry_dialog(Some((&shown, &open)), &mut drawn, &buttons);
        let (x, y) = centre(&drawn, buttons.confirm);
        assert_eq!(drawn.pointer_release(x, y, PointerButton::Primary), None);
    }

    /// A blocker listed meanwhile: the confirming button now says something else, and what
    /// was pressed on it does not confirm that.
    #[test]
    fn a_press_does_not_confirm_a_button_that_now_says_something_else() {
        let appearance = Appearance::default();
        let anyway = DialogView {
            confirm: "Shut Down Anyway".into(),
            countdown: None,
            blockers: vec!["Editor: unsaved work".into()],
            ..power_off(10, true)
        };

        let (mut shown, open) = dialog_ui(&appearance, &power_off(10, true));
        let (x, y) = centre(&shown, open.confirm);
        shown.pointer_press(x, y, PointerButton::Primary);
        let (mut drawn, buttons) = dialog_ui(&appearance, &anyway);
        carry_dialog(Some((&shown, &open)), &mut drawn, &buttons);
        let (x, y) = centre(&drawn, buttons.confirm);
        assert_eq!(drawn.pointer_release(x, y, PointerButton::Primary), None);

        let (mut shown, open) = dialog_ui(&appearance, &power_off(10, true));
        shown.set_focus(Some(open.confirm));
        shown.key(Key::Text(" ".into()));
        let (mut drawn, buttons) = dialog_ui(&appearance, &anyway);
        carry_dialog(Some((&shown, &open)), &mut drawn, &buttons);
        assert_eq!(drawn.release_key(Key::Text(" ".into())), None);
        assert_eq!(drawn.focus(), Some(buttons.cancel));

        // The firmware button the same: a new blocker, or another label, is another button.
        let blocked = DialogView {
            blockers: anyway.blockers.clone(),
            ..power_off(10, true)
        };
        let relabelled = DialogView {
            firmware: Some("Restart to Firmware Setup Anyway".into()),
            ..power_off(10, true)
        };
        for next in [blocked, relabelled] {
            let (mut shown, open) = dialog_ui(&appearance, &power_off(10, true));
            let (x, y) = centre(&shown, open.firmware.expect("offered"));
            shown.pointer_press(x, y, PointerButton::Primary);
            let (mut drawn, buttons) = dialog_ui(&appearance, &next);
            carry_dialog(Some((&shown, &open)), &mut drawn, &buttons);
            let (x, y) = centre(&drawn, buttons.firmware.expect("offered"));
            assert_eq!(drawn.pointer_release(x, y, PointerButton::Primary), None);
        }
    }

    /// M25f: the same for a Space held on the focused button.
    #[test]
    fn a_space_held_across_the_second_clicks_its_button() {
        let appearance = Appearance::default();
        let (mut shown, open) = dialog_ui(&appearance, &power_off(10, true));
        shown.set_focus(Some(open.confirm));
        shown.key(Key::Text(" ".into()));
        let (mut drawn, buttons) = dialog_ui(&appearance, &power_off(9, true));
        carry_dialog(Some((&shown, &open)), &mut drawn, &buttons);
        assert_eq!(
            drawn.release_key(Key::Text(" ".into())),
            Some(Event::Clicked(buttons.confirm))
        );
    }

    /// The dialog is drawn again each second, and a screen reader's click on a button it read the
    /// second before must find it. `Ui::carry` passes the focus by the same match as the
    /// accessible objects, which only Sal can read.
    #[test]
    fn a_second_less_leaves_the_buttons_of_a_dialog_the_same() {
        let at = |seconds| {
            let (ui, open) = dialog_ui(&Appearance::default(), &power_off(seconds, true));
            let buttons = [Some(open.cancel), open.firmware, Some(open.confirm)];
            (ui, buttons)
        };
        for (n, name) in ["Cancel", "Firmware", "Confirm"].into_iter().enumerate() {
            let (mut before, buttons) = at(60);
            before.set_focus(buttons[n]);
            let (mut after, buttons) = at(59);
            after.carry(&before);
            assert!(buttons[n].is_some());
            assert_eq!(after.focus(), buttons[n], "{name}");
        }
    }

    #[test]
    fn the_headset_dialog_is_an_alert_dialog_with_headphones_chosen_in_one_radio_group() {
        let view = HeadsetView::new();
        let (mut ui, choices) = headset_ui(&Appearance::default(), &view);
        assert_eq!(ui.root_role, RootRole::AlertDialog);
        assert_eq!(ui.title, "What did you plug in?");
        assert!(ui.is_active(choices.headphones));
        assert!(!ui.is_active(choices.headset));
        ui.set_focus(Some(choices.headphones));
        ui.key(Key::Down);
        assert!(
            ui.is_active(choices.headset) && !ui.is_active(choices.headphones),
            "one radio group: the arrows move the choice"
        );
        assert!(ui.size().0 >= WIDTH);
    }

    #[test]
    fn an_output_number_is_an_accent_status_at_the_top_over_bars_and_docks() {
        let ui = number_ui(&Appearance::default(), 2);
        assert_eq!(ui.root_role, RootRole::Status);
        assert_eq!(ui.title, "Display 2");
        let palette = sal::palette(&Appearance::default());
        assert_eq!(ui.theme.island, Rgba(palette.acc));
        assert_eq!(ui.theme.text, Rgba(palette.acc_ink));
        let shown = number_options(true);
        assert_eq!(shown.layer, Layer::Overlay);
        assert_eq!(shown.anchor, Anchor::TOP);
        assert_eq!(shown.margin, [NUMBER_MARGIN, 0, 0, 0]);
        assert_eq!(
            shown.exclusive_zone, -1,
            "on the output whatever sits there"
        );
        assert_eq!(shown.keyboard, KeyboardInteractivity::None);
        assert_eq!(shown.input_region, Some(Vec::new()));
        assert_eq!(number_options(false).layer, Layer::Background);
    }

    #[test]
    fn the_theme_is_the_panel_of_the_visual_language() {
        let appearance = Appearance::default();
        let palette = sal::palette(&appearance);
        let theme = theme(&appearance);
        assert_eq!(theme.island_radius, 30.0);
        assert_eq!(theme.island_padding, 18.0);
        assert_eq!(theme.warning, Rgba(palette.warn));
        assert_eq!(theme.island, Rgba(palette.surf));
        assert_eq!(theme.background.0[3], 0, "transparent around the fill");
    }

    #[test]
    fn the_number_is_body_text_of_the_system_font_with_tabular_figures() {
        let (core, _events) = tokio::sync::mpsc::channel(1);
        let (answers, _answered) = tokio::sync::mpsc::channel(1);
        let (paired, _pairing) = tokio::sync::mpsc::channel(1);
        let (audio, _commands) = tokio::sync::mpsc::unbounded_channel();
        let inputs = Rc::new(RefCell::new(Vec::new()));
        let mut osd = Osd::new(inputs, None, core, answers, paired, audio, unasked());
        osd.appearance = Appearance {
            font_size: 22.0,
            ..Appearance::default()
        };
        let built = osd.build(&level(45.0, 100.0), 45.0, 1);
        let (ui, widgets) = built.expect("the level is built");
        assert_eq!(ui.theme.font_size, 22.0);
        let style = ui.widget(widgets.number).text_style();
        assert_eq!(
            (style.scale, style.weight),
            (sal::size::BODY.scale, sal::size::BODY.weight)
        );
        assert_eq!(
            style.features,
            [*b"tnum"],
            "its digits change in place (VL6)"
        );
    }

    #[test]
    fn an_open_window_takes_the_new_appearance_and_keeps_its_measures() {
        let old = Appearance::default();
        let new = Appearance {
            dark: !old.dark,
            font_size: old.font_size * 2.0,
            ..old
        };
        let (mut open, _) = dialog_ui(&old, &power_off(60, false));
        restyle(&mut open, &new, false);
        let (drawn, _) = dialog_ui(&new, &power_off(60, false));
        assert_eq!(open.theme.text, drawn.theme.text);
        assert_eq!(open.theme.font_size, drawn.theme.font_size);
        assert_eq!(open.theme.island_padding, drawn.theme.island_padding);

        let mut open = number_ui(&old, 2);
        restyle(&mut open, &new, true);
        let drawn = number_ui(&new, 2);
        assert_eq!(open.theme.island, drawn.theme.island);
        assert_eq!(open.theme.text, drawn.theme.text);
    }

    #[test]
    fn the_headset_dialog_keeps_one_idle_timer() {
        let mut wake = Wake::default();
        wake.set(athanor_osd::headset::IDLE);
        let first = wake.0.take().unwrap();
        let source = glib::MainContext::default()
            .find_source_by_id(&first)
            .unwrap();
        wake.0.set(Some(first));
        wake.set(athanor_osd::headset::IDLE);
        assert!(source.is_destroyed(), "the earlier turn is cancelled");
    }
}
