//! Sound (doc_settings.md SE10): the `athanor-controls` Audio page without its media controls
//! (outputs, inputs, volumes, the applications' streams), then the rows Settings adds: the
//! amplification above 100 % (`doc_control_center.md` CC5), the balance of each device with a
//! left and a right channel, the profile of each card, the event sounds and their theme. The
//! devices' rows are commands of the one audio model of the process; the amplification and the
//! event sounds are `org.gnome.desktop.sound`'s keys, written through SE7's table. The model
//! follows `allow-volume-above-100-percent`, and with it the slider of every surface.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use athanor_controls::sal::{audio, Turn};
use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_services::audio::{AudioCommand, AudioState};
use athanor_settings_core::writes::handle;

use super::{Bind, Bound, Ctx, Page, RowSpec};
use crate::gsettings::Store;
use crate::i18n::tr;
use crate::row;

const PAGE: &str = "sound";
const SOUND: &str = "org.gnome.desktop.sound";
/// The height of the page's viewport, as the Accessibility page's.
// shortcut: a fixed viewport, until Settings' window takes its height from the compositor
// (SL3); a taller window still scrolls the page in 440 px.
const VIEW_HEIGHT: f32 = 440.0;
/// The step of a balance slider, over -100 (all to the left) to 100 (all to the right).
const BALANCE_STEP: f64 = 5.0;

/// What a control of the page's own rows does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    Amplify,
    EventSounds,
    Theme,
    /// The balance of [`Rows::devices`]' device at this index.
    Balance(usize),
    /// The profile of [`Rows::cards`]' card at this index.
    Profile(usize),
}

impl Bind for Control {
    type Slot = Control;

    /// A refused write of a key, and a command the model cannot take, are shown on their row;
    /// a command the sound server refuses is shown by the Audio page's note, as in the bar.
    fn slot(self) -> Option<Control> {
        Some(self)
    }
}

/// A device with a balance: an output, else an input, by its server name, with its label.
#[derive(Clone, Debug, PartialEq)]
struct Balanced {
    sink: bool,
    name: String,
    label: String,
}

/// A card with profiles: its server name, what names it (the labels of the devices it carries,
/// else its own), its profiles as (name, label), and the active one's index.
#[derive(Clone, Debug, PartialEq)]
struct CardRow {
    name: String,
    devices: String,
    profiles: Vec<(String, String)>,
    active: usize,
}

/// The rows the model gives the page: the page is drawn again when they change.
#[derive(Clone, Debug, Default, PartialEq)]
struct Rows {
    devices: Vec<Balanced>,
    cards: Vec<CardRow>,
}

impl Rows {
    fn of(state: &AudioState) -> Rows {
        let all = || {
            let outputs = state.outputs.iter().map(|device| (true, device));
            outputs.chain(state.inputs.iter().map(|device| (false, device)))
        };
        let devices = all()
            .filter(|(_, device)| device.balance.is_some())
            .map(|(sink, device)| Balanced {
                sink,
                name: device.name.clone(),
                label: device.label.clone(),
            })
            .collect();
        let cards = state
            .cards
            .iter()
            .filter(|card| !card.profiles.is_empty())
            .map(|card| {
                let labels: Vec<&str> = all()
                    .filter(|(_, device)| device.card == Some(card.index))
                    .map(|(_, device)| device.label.as_str())
                    .collect();
                // A card set to a profile with no device, such as "Off", keeps its row, so the
                // person can switch it back.
                CardRow {
                    name: card.name.clone(),
                    devices: if labels.is_empty() {
                        card.label.clone()
                    } else {
                        labels.join(", ")
                    },
                    profiles: card
                        .profiles
                        .iter()
                        .map(|profile| (profile.name.clone(), profile.label.clone()))
                        .collect(),
                    active: card
                        .profiles
                        .iter()
                        .position(|profile| card.active.as_deref() == Some(&profile.name))
                        .unwrap_or_default(),
                }
            })
            .collect();
        Rows { devices, cards }
    }

    /// The balance of each of [`Rows::devices`], as the model gives it.
    fn balances(state: &AudioState, devices: &[Balanced]) -> Vec<Option<f64>> {
        devices
            .iter()
            .map(|wanted| {
                let list = if wanted.sink {
                    &state.outputs
                } else {
                    &state.inputs
                };
                list.iter()
                    .find(|device| device.name == wanted.name)
                    .and_then(|device| device.balance)
            })
            .collect()
    }
}

/// The Sound page, on GSettings' default backend.
pub fn new() -> Box<dyn Page> {
    Box::new(Sound {
        store: Store::default(),
        audio: RefCell::new(None),
        rows: Rows::default(),
        themes: themes(&data_dirs()),
        bound: Bound::default(),
    })
}

/// The page of SE10.
pub struct Sound {
    store: Store,
    /// The shared Audio page, made at the first look at the page's presence: from then on its
    /// model wakes the window at each change, so the page joins the sidebar when the sound
    /// server answers.
    audio: RefCell<Option<audio::Page>>,
    /// The rows drawn.
    rows: Rows,
    /// The sound themes installed, as (directory name, name).
    themes: Vec<(String, String)>,
    bound: Bound<Control>,
}

impl Sound {
    /// The rows of the devices' balance and the cards' profiles.
    fn devices(&mut self, ctx: &Ctx, ui: &mut Ui, body: WidgetId, state: &AudioState) {
        self.rows = Rows::of(state);
        if self.rows.devices.is_empty() && self.rows.cards.is_empty() {
            return;
        }
        let group = group(ctx, ui, body, &tr("Devices"));
        let balances = Rows::balances(state, &self.rows.devices);
        for (at, (device, balance)) in self.rows.devices.iter().zip(balances).enumerate() {
            let added = row::slider(
                ui,
                group,
                ctx.look,
                // Named with the device, so two devices' sliders read apart.
                &tr("Balance of {}").replacen("{}", &device.label, 1),
                Some(&self.bound.note(
                    Control::Balance(at),
                    tr("From the left to the right channel"),
                )),
                -100.0,
                100.0,
                BALANCE_STEP,
                balance.unwrap_or_default(),
            );
            if let Some(id) = added {
                self.bound.push(id, Control::Balance(at));
            }
        }
        for (at, card) in self.rows.cards.iter().enumerate() {
            let items: Vec<&str> = card
                .profiles
                .iter()
                .map(|(_, label)| label.as_str())
                .collect();
            let row = RowSpec {
                control: Control::Profile(at),
                title: &tr("Profile of {}").replacen("{}", &card.devices, 1),
                note: String::new(),
            };
            self.bound
                .drop_down(ui, group, ctx.look, row, &items, card.active);
        }
    }

    /// CC5's opt-in to raise the output above 100 %.
    fn amplification(&mut self, ctx: &Ctx, ui: &mut Ui, body: WidgetId) {
        let Some(on) = self.get::<bool>("allow-volume-above-100-percent") else {
            return;
        };
        let group = group(ctx, ui, body, &tr("Volume"));
        let row = RowSpec {
            control: Control::Amplify,
            title: &tr("Volume above 100%"),
            note: tr("Let the output go up to 150%; the sound can distort"),
        };
        self.bound.switch(ui, group, row, on);
    }

    /// The event sounds' switch, and the theme's drop-down when two or more are installed.
    fn events(&mut self, ctx: &Ctx, ui: &mut Ui, body: WidgetId) {
        let Some(on) = self.get::<bool>("event-sounds") else {
            return;
        };
        let group = group(ctx, ui, body, &tr("Event sounds"));
        let row = RowSpec {
            control: Control::EventSounds,
            title: &tr("Event sounds"),
            note: tr("Play a sound for alerts and other events"),
        };
        self.bound.switch(ui, group, row, on);
        if self.themes.len() < 2 {
            return;
        }
        let Some(theme) = self.get::<String>("theme-name") else {
            return;
        };
        // A theme that is not installed shows the first: nothing is written until a choice.
        let at = self
            .themes
            .iter()
            .position(|(id, _)| *id == theme)
            .unwrap_or_default();
        let items: Vec<&str> = self.themes.iter().map(|(_, name)| name.as_str()).collect();
        let row = RowSpec {
            control: Control::Theme,
            title: &tr("Sound theme"),
            note: String::new(),
        };
        self.bound.drop_down(ui, group, ctx.look, row, &items, at);
    }

    /// The value of `key`, when the table gives the page that key and its schema is installed.
    fn get<T>(&self, key: &str) -> Option<T>
    where
        T: athanor_settings_core::writes::Value
            + glib::variant::FromVariant
            + glib::variant::StaticVariantType,
    {
        let handle = handle::<T>(PAGE, SOUND, key)?;
        self.store
            .read(&handle)
            .map_err(|error| tracing::warn!(%error, "a sound row is not shown"))
            .ok()
    }

    /// Writes `value` to `key` through the table.
    fn set<T>(&self, key: &str, value: T) -> Result<(), String>
    where
        T: athanor_settings_core::writes::Value
            + glib::variant::ToVariant
            + glib::variant::StaticVariantType,
    {
        let handle = handle::<T>(PAGE, SOUND, key)
            .ok_or_else(|| format!("{SOUND} {key} is not the Sound page's to write"))?;
        self.store
            .write(&handle, value)
            .map_err(|error| error.to_string())
    }

    /// The command of the person's change to the device row of `control`, drawn as `id`.
    fn command(&self, ui: &Ui, id: WidgetId, control: Control) -> Option<AudioCommand> {
        match control {
            Control::Balance(at) => {
                let device = self.rows.devices.get(at)?;
                Some(AudioCommand::Balance {
                    sink: device.sink,
                    name: device.name.clone(),
                    // Clamped, so the cast cannot truncate; NaN is 0.
                    percent: ui.value(id)?.clamp(-100.0, 100.0).round() as i32,
                })
            }
            Control::Profile(at) => {
                let card = self.rows.cards.get(at)?;
                let (profile, _) = card.profiles.get(ui.chosen(id)?)?;
                Some(AudioCommand::Profile {
                    card: card.name.clone(),
                    profile: profile.clone(),
                })
            }
            Control::Amplify | Control::EventSounds | Control::Theme => None,
        }
    }

    /// Writes the key of `control`, drawn as `id`.
    fn write(&self, ui: &Ui, id: WidgetId, control: Control) -> Result<(), String> {
        match control {
            Control::Amplify => self.set("allow-volume-above-100-percent", ui.is_active(id)),
            Control::EventSounds => self.set("event-sounds", ui.is_active(id)),
            Control::Theme => match ui.chosen(id).and_then(|at| self.themes.get(at)) {
                Some((theme, _)) => self.set("theme-name", theme.clone()),
                None => Ok(()),
            },
            Control::Balance(_) | Control::Profile(_) => Ok(()),
        }
    }
}

impl Page for Sound {
    fn refusal(&mut self) -> Option<String> {
        self.bound.refusal()
    }

    /// Listed once the sound server has answered with a device (SE3).
    fn present(&self, ctx: &Ctx) -> bool {
        let Some(services) = ctx.services else {
            return false;
        };
        let device = self
            .audio
            .borrow_mut()
            .get_or_insert_with(|| audio::Page::without_media(services))
            .face()
            .is_some();
        // A card with no device left, set to "Off", still has a row to set it back.
        device || !Rows::of(&services.audio.0.borrow()).cards.is_empty()
    }

    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Sound"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let view = ui.scroll(column, VIEW_HEIGHT);
        let body = row::column(ui, view);
        if let Some(services) = ctx.services {
            let look = ctx.controls_look(|_| None, 16.0);
            self.audio
                .get_mut()
                .get_or_insert_with(|| audio::Page::without_media(services))
                .build(ui, body, None, &look);
            let state = services.audio.0.borrow().clone();
            self.amplification(ctx, ui, body);
            self.devices(ctx, ui, body, &state);
        }
        self.events(ctx, ui, body);
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        if let Some(audio) = self.audio.get_mut() {
            if audio.event(ui, event) {
                return;
            }
        }
        let (Event::Toggled(id) | Event::Changed(id)) = *event else {
            return;
        };
        let Some(control) = self.bound.find(id) else {
            return;
        };
        if let Some(command) = self.command(ui, id, control) {
            let sent = ctx.services.map(|services| services.audio.1.send(command));
            if !matches!(sent, Some(Ok(()))) {
                tracing::error!("the audio model ended; the command is dropped");
                self.bound.refuse(control, tr("the sound service stopped"));
                ctx.dirty.notify();
            }
            return;
        }
        match self.write(ui, id, control) {
            Ok(()) => {
                if self.bound.saved_at(control) {
                    ctx.dirty.notify();
                }
            }
            Err(error) => {
                tracing::error!(%error, "cannot write a sound setting");
                self.bound.refuse(control, error);
                // Drawn again from the store, so the control shows what holds, with the error.
                ctx.dirty.notify();
            }
        }
    }

    fn turn(&mut self, ctx: &Ctx, ui: &mut Ui) -> Turn {
        let Some(audio) = self.audio.get_mut() else {
            return Turn::Unchanged;
        };
        // Only a new state, or a refusal, of the model moves the rows: between two, a slider
        // the person moved stays where it is.
        let shared = audio.turn(ui);
        let Some(services) = ctx.services else {
            return shared;
        };
        if shared != Turn::Updated {
            return shared;
        }
        let state = services.audio.0.borrow();
        if Rows::of(&state) != self.rows {
            return Turn::Rebuild;
        }
        let balances = Rows::balances(&state, &self.rows.devices);
        for (at, balance) in balances.into_iter().enumerate() {
            if let (Some(id), Some(balance)) = (self.bound.widget(Control::Balance(at)), balance) {
                // As the sound server gives it, as the shared page shows a volume.
                let _moved = ui.set_exact_value(id, balance);
            }
        }
        // A refused profile leaves the card's active one, which the drop-down shows again.
        for (at, card) in self.rows.cards.iter().enumerate() {
            let Some(id) = self.bound.widget(Control::Profile(at)) else {
                continue;
            };
            if ui.chosen(id) != Some(card.active) {
                let items: Vec<&str> = card
                    .profiles
                    .iter()
                    .map(|(_, label)| label.as_str())
                    .collect();
                let _reset = ui.set_drop_down(id, &items, card.active);
            }
        }
        Turn::Updated
    }

    fn leave(&mut self) {
        self.bound.saved();
        if let Some(audio) = self.audio.get_mut() {
            audio.discarded();
        }
    }
}

/// A group of the page under its heading.
fn group(ctx: &Ctx, ui: &mut Ui, parent: WidgetId, name: &str) -> WidgetId {
    let group = ui.add(parent, Kind::Group(name.to_owned()));
    row::heading(ui, group, ctx.look, name);
    group
}

/// The directories sound themes are looked for in, as the freedesktop sound theme
/// specification names them: `$XDG_DATA_HOME`, then `$XDG_DATA_DIRS`.
fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    home.into_iter()
        .chain(system.split(':').map(PathBuf::from))
        .filter(|dir| dir.is_absolute())
        .collect()
}

/// The sound themes of `dirs`, as (directory name, `Name=` of its `index.theme`), sorted by
/// name; a theme in more than one directory counts once, as the first has it.
fn themes(dirs: &[PathBuf]) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir.join("sounds")) else {
            continue;
        };
        for entry in entries.flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if found.iter().any(|(seen, _)| *seen == id) {
                continue;
            }
            let Ok(index) = std::fs::read_to_string(entry.path().join("index.theme")) else {
                continue;
            };
            let name = index
                .lines()
                .find_map(|line| line.strip_prefix("Name="))
                .map_or_else(|| id.clone(), |name| name.trim().to_owned());
            found.push((id, name));
        }
    }
    found.sort_by(|a, b| a.1.cmp(&b.1));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gsettings::testing::{self, gnome_schema, TempDir};
    use crate::pages::test_harness::{on_context, settle, Harness, Models};
    use athanor_services::audio::{Card, Device, Profile};

    fn device(name: &str, balance: Option<f64>, card: Option<u32>) -> Device {
        Device {
            name: name.to_owned(),
            label: name.to_uppercase(),
            percent: 50.0,
            muted: false,
            balance,
            card,
        }
    }

    /// Stereo speakers and a mono HDMI output, a microphone on the speakers' card.
    fn state() -> AudioState {
        AudioState {
            outputs: vec![
                device("speakers", Some(0.0), Some(1)),
                device("hdmi", None, None),
            ],
            inputs: vec![device("mic", None, Some(1))],
            default_output: Some("speakers".to_owned()),
            default_input: Some("mic".to_owned()),
            cards: vec![Card {
                index: 1,
                name: "pci".to_owned(),
                label: "Built-in Audio".to_owned(),
                profiles: vec![
                    Profile {
                        name: "stereo".to_owned(),
                        label: "Analog stereo".to_owned(),
                    },
                    Profile {
                        name: "off".to_owned(),
                        label: "Off".to_owned(),
                    },
                ],
                active: Some("stereo".to_owned()),
                ports: Vec::new(),
            }],
            settled: true,
            ..AudioState::default()
        }
    }

    /// The page on a private store with GNOME's sound schema, whose keyfile writes beneath
    /// `root` alone, and with `themes` installed.
    fn page(name: &str, root: &str, themes: &[&str]) -> (Sound, PathBuf, TempDir) {
        let schemas = [(
            "org.gnome.desktop.sound.gschema.xml",
            gnome_schema("org.gnome.desktop.sound.gschema.xml"),
        )];
        let (store, keyfile, dir) = testing::store(&format!("sound-{name}"), &schemas, root);
        let page = Sound {
            store,
            audio: RefCell::new(None),
            rows: Rows::default(),
            themes: themes
                .iter()
                .map(|id| ((*id).to_owned(), id.to_uppercase()))
                .collect(),
            bound: Bound::default(),
        };
        (page, keyfile, dir)
    }

    /// The harness with `models` lent, `state` published and the bridge settled.
    fn harness(
        context: &glib::MainContext,
        models: &Models,
        page: &Sound,
        state: AudioState,
    ) -> Harness {
        let mut harness = Harness::new();
        harness.services = Some(models.services.clone());
        // The first look makes the shared page, whose bridge then follows the model.
        page.present(&harness.ctx());
        models.audio.send_replace(state);
        settle(context);
        harness
    }

    fn written(keyfile: &Path) -> String {
        std::fs::read_to_string(keyfile).unwrap_or_default()
    }

    #[test]
    fn the_page_is_listed_once_the_server_answers_with_a_device() {
        on_context(|context| {
            let models = Models::new();
            let (page, _, _dir) = page("listed", "/", &[]);
            let mut harness = Harness::new();
            assert!(!page.present(&harness.ctx()), "no models, no page");
            harness.services = Some(models.services.clone());
            settle(context);
            assert!(!page.present(&harness.ctx()), "before the server answers");
            models.audio.send_replace(AudioState {
                settled: true,
                ..AudioState::default()
            });
            settle(context);
            assert!(!page.present(&harness.ctx()), "a server with no device");
            models.audio.send_replace(state());
            settle(context);
            assert!(page.present(&harness.ctx()));
        });
    }

    #[test]
    fn a_device_row_sends_its_command_and_absent_rows_stay_absent() {
        on_context(|context| {
            let mut models = Models::new();
            let (mut page, keyfile, _dir) = page("devices", "/", &[]);
            let mut harness = harness(context, &models, &page, state());
            harness.draw(&mut page);

            assert!(
                page.bound.widget(Control::Balance(1)).is_none(),
                "HDMI is mono"
            );
            assert!(page.bound.widget(Control::Profile(1)).is_none(), "one card");
            assert!(
                page.bound.widget(Control::Theme).is_none(),
                "one theme or none: no choice to offer"
            );
            assert_eq!(page.rows.cards[0].devices, "SPEAKERS, MIC");

            let balance = page
                .bound
                .widget(Control::Balance(0))
                .expect("the speakers' balance");
            let moved = harness
                .ui
                .set_exact_value(balance, -30.0)
                .expect("the slider moved");
            harness.event(&mut page, &moved);
            assert_eq!(
                models.audio_commands.try_recv(),
                Ok(AudioCommand::Balance {
                    sink: true,
                    name: "speakers".to_owned(),
                    percent: -30
                })
            );
            let profile = page
                .bound
                .widget(Control::Profile(0))
                .expect("the card's profile");
            assert!(
                matches!(&harness.ui.widget(profile).kind,
                    Kind::DropDown(drop) if drop.name() == "Profile of SPEAKERS, MIC"),
                "named with the devices it carries"
            );
            harness
                .ui
                .set_drop_down(profile, &["Analog stereo", "Off"], 1);
            harness.event(&mut page, &Event::Changed(profile));
            assert_eq!(
                models.audio_commands.try_recv(),
                Ok(AudioCommand::Profile {
                    card: "pci".to_owned(),
                    profile: "off".to_owned()
                })
            );
            assert!(
                models.audio_commands.try_recv().is_err(),
                "one command each"
            );
            assert_eq!(written(&keyfile), "", "a device row writes no key");
            assert_eq!(
                harness.turn(&mut page),
                Turn::Unchanged,
                "before the server answers"
            );
            assert_eq!(
                harness.ui.value(balance),
                Some(-30.0),
                "the moved slider stays"
            );

            // The server refuses the profile: the drop-down shows the active one again.
            models.audio.send_replace(AudioState {
                refused: 1,
                ..state()
            });
            settle(context);
            assert_eq!(harness.turn(&mut page), Turn::Updated);
            assert_eq!(harness.ui.chosen(profile), Some(0));

            // The server takes a balance that changes nothing it reports, as at no volume: the
            // model publishes the same state again, and the slider goes back to it.
            let moved = harness
                .ui
                .set_exact_value(balance, -30.0)
                .expect("the slider moved");
            harness.event(&mut page, &moved);
            models.audio.send_modify(|_| {});
            settle(context);
            assert_eq!(harness.turn(&mut page), Turn::Updated);
            assert_eq!(harness.ui.value(balance), Some(0.0));

            // The model moves the balance: the slider follows in place; a card goes: drawn again.
            let mut moved = state();
            moved.outputs[0].balance = Some(40.0);
            models.audio.send_replace(moved.clone());
            settle(context);
            assert_eq!(harness.turn(&mut page), Turn::Updated);
            assert_eq!(harness.ui.value(balance), Some(40.0));
            moved.cards.clear();
            models.audio.send_replace(moved);
            settle(context);
            assert_eq!(harness.turn(&mut page), Turn::Rebuild);
            assert!(
                page.bound.widget(Control::Profile(0)).is_none(),
                "no card, no profile"
            );
        });
    }

    /// A screen reader that starts to speak adds its voice as a stream: the page follows in
    /// place, and the keyboard stays on the page's own row.
    #[test]
    fn a_stream_that_comes_keeps_the_focus_on_a_row_of_the_page() {
        on_context(|context| {
            let models = Models::new();
            let (mut page, _, _dir) = page("stream-focus", "/", &[]);
            let mut harness = harness(context, &models, &page, state());
            harness.draw(&mut page);
            let balance = page
                .bound
                .widget(Control::Balance(0))
                .expect("the speakers' balance");
            harness.ui.set_focus(Some(balance));
            assert_eq!(harness.ui.focus(), Some(balance));

            models.audio.send_replace(AudioState {
                streams: vec![athanor_services::audio::Stream {
                    index: 64,
                    label: "speech-dispatcher-espeak-ng".to_owned(),
                    percent: 100.0,
                    muted: false,
                }],
                ..state()
            });
            settle(context);
            // The harness does what the window does with the turn: a rebuild draws the page again.
            let turn = harness.turn(&mut page);
            assert_eq!(harness.ui.focus(), Some(balance), "the focus stays");
            assert_eq!(turn, Turn::Updated, "the page follows in place");
        });
    }

    #[test]
    fn a_card_set_to_a_profile_with_no_device_keeps_its_row_and_the_page() {
        on_context(|context| {
            let models = Models::new();
            let (mut page, _, _dir) = page("off", "/", &[]);
            let mut harness = harness(context, &models, &page, state());
            harness.draw(&mut page);

            // "Off" leaves the card with no device, and no other device is listed.
            let mut off = state();
            off.outputs.clear();
            off.inputs.clear();
            off.cards[0].active = Some("off".to_owned());
            models.audio.send_replace(off);
            settle(context);
            assert!(
                page.present(&harness.ctx()),
                "the page stays in the sidebar"
            );
            assert_eq!(harness.turn(&mut page), Turn::Rebuild);
            harness.draw(&mut page);
            let profile = page
                .bound
                .widget(Control::Profile(0))
                .expect("the card's row stays");
            assert!(
                matches!(&harness.ui.widget(profile).kind,
                    Kind::DropDown(drop) if drop.name() == "Profile of Built-in Audio"),
                "named with the card itself"
            );
            assert_eq!(harness.ui.chosen(profile), Some(1), "Off");
        });
    }

    #[test]
    fn the_event_sounds_write_their_keys_alone() {
        on_context(|context| {
            let models = Models::new();
            let (mut page, keyfile, _dir) = page("events", "/", &["freedesktop", "ocean"]);
            let mut harness = harness(context, &models, &page, state());
            harness.draw(&mut page);
            page.leave();
            harness.draw(&mut page);
            assert_eq!(written(&keyfile), "", "opening and drawing write nothing");

            let events = page.bound.widget(Control::EventSounds).expect("the switch");
            let toggled = harness.ui.set_active(events, false).expect("toggled");
            harness.event(&mut page, &toggled);
            let theme = page.bound.widget(Control::Theme).expect("two themes");
            harness
                .ui
                .set_drop_down(theme, &["FREEDESKTOP", "OCEAN"], 1);
            harness.event(&mut page, &Event::Changed(theme));
            let keys: Vec<String> = written(&keyfile)
                .lines()
                .filter(|line| line.contains('='))
                .map(str::to_owned)
                .collect();
            assert_eq!(keys, ["event-sounds=false", "theme-name='ocean'"]);
            assert!(!harness.dirty.take(), "the writes succeeded");
        });
    }

    #[test]
    fn the_amplification_is_written_read_back_and_absent_without_its_schema() {
        on_context(|context| {
            let models = Models::new();
            let (mut page, keyfile, _dir) = page("amplify", "/", &[]);
            let mut harness = harness(context, &models, &page, state());
            harness.draw(&mut page);
            let amplify = harness.switch("Volume above 100%");
            assert!(!harness.ui.is_active(amplify), "off by default");
            harness.toggle(&mut page, "Volume above 100%", true);
            assert!(written(&keyfile).contains("allow-volume-above-100-percent=true"));
            assert!(page.bound.error(Control::Amplify).is_none());

            // Settings starts again: another page on the same store.
            let mut again = Sound {
                store: page.store,
                audio: RefCell::new(None),
                rows: Rows::default(),
                themes: Vec::new(),
                bound: Bound::default(),
            };
            harness.draw(&mut again);
            let amplify = again.bound.widget(Control::Amplify).expect("the switch");
            assert!(harness.ui.is_active(amplify), "read back");

            let other =
                r#"<schemalist><schema id="org.example" path="/org/example/"/></schemalist>"#;
            let schemas = [("org.example.gschema.xml", other.to_owned())];
            let (store, _, _dir) = testing::store("sound-no-schema", &schemas, "/");
            again.store = store;
            harness.draw(&mut again);
            assert!(again.bound.widget(Control::Amplify).is_none(), "no schema");
        });
    }

    #[test]
    fn a_refused_write_is_noted_on_its_row() {
        on_context(|context| {
            let models = Models::new();
            let (mut page, _, _dir) = page("refused", "/org/elsewhere/", &[]);
            let mut harness = harness(context, &models, &page, state());
            harness.draw(&mut page);
            let events = page.bound.widget(Control::EventSounds).expect("the switch");
            let toggled = harness.ui.set_active(events, false).expect("toggled");
            harness.event(&mut page, &toggled);
            assert!(harness.dirty.take(), "drawn again with the store's value");
            assert!(page
                .bound
                .error(Control::EventSounds)
                .is_some_and(|error| error.ends_with("is not writable")));
        });
    }

    #[test]
    fn a_theme_is_a_directory_with_an_index_and_counts_once() {
        let root =
            std::env::temp_dir().join(format!("athanor-sound-themes-{}", std::process::id()));
        let (home, system) = (root.join("home"), root.join("system"));
        for (dir, id, index) in [
            (&home, "ocean", Some("[Sound Theme]\nName=Ocean\n")),
            (
                &system,
                "ocean",
                Some("[Sound Theme]\nName=Ocean, system\n"),
            ),
            (
                &system,
                "freedesktop",
                Some("[Sound Theme]\nName=Default\n"),
            ),
            (&system, "alsa", None),
        ] {
            let theme = dir.join("sounds").join(id);
            std::fs::create_dir_all(&theme).expect("mkdir");
            if let Some(index) = index {
                std::fs::write(theme.join("index.theme"), index).expect("index.theme");
            }
        }
        let found = themes(&[home, system, root.join("absent")]);
        std::fs::remove_dir_all(&root).expect("cleanup");
        assert_eq!(
            found,
            [
                ("freedesktop".to_owned(), "Default".to_owned()),
                ("ocean".to_owned(), "Ocean".to_owned()),
            ]
        );
    }

    /// A command the audio model can no longer take is said, not only logged.
    #[test]
    fn a_lost_audio_command_is_shown_and_spoken() {
        on_context(|context| {
            let models = Models::new();
            let (mut page, _, _dir) = page("lost", "/", &[]);
            let mut harness = harness(context, &models, &page, state());
            harness.draw(&mut page);
            let Models { audio_commands, .. } = models;
            drop(audio_commands);
            let id = page.bound.widget(Control::Balance(0)).expect("a balance");
            let _moved = harness.ui.set_exact_value(id, 10.0);
            harness.event(&mut page, &Event::Changed(id));
            harness.draw(&mut page);
            assert!(harness
                .ui
                .announcement()
                .is_some_and(|(text, _)| text.starts_with("Not saved: ")));
        });
    }
}
