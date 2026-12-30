//! The audio page drawn with athanor-sal (doc_bar.md, BR3; doc_settings.md, SE10): output and
//! input volume, mute, the device in use, the applications' playback streams, and the media
//! controls, as the GTK page shows them. The sound server is reached by the model in
//! athanor-services; the page only applies the state the model publishes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use athanor_sal::{Event, Image, Kind, TextStyle, Ui, WidgetId};
use athanor_services::audio::{self, AudioCommand, AudioState, Device, Stream};
use athanor_services::media::MediaCommand;
use tokio::sync::mpsc;

use super::widgets::{column, switch_row, Failure, Look};
use super::Turn;
use crate::bridge;
use crate::i18n::{tr, tr_with};
use crate::media::{Media, NowPlaying};
use crate::Services;

thread_local! {
    static SERVICE: RefCell<Option<Rc<Service>>> = const { RefCell::new(None) };
}

/// The audio and media models of the process, which every page shows.
struct Service {
    /// The model's last state, which `bridge::follow` keeps current.
    state: RefCell<AudioState>,
    commands: mpsc::UnboundedSender<AudioCommand>,
    media: RefCell<Option<Rc<Media>>>,
    /// Counts the states of both models, so that a page shows one it has not seen.
    states: Cell<u64>,
    /// Counts the actions that did not complete.
    failures: Cell<u64>,
}

impl Service {
    fn get(services: &Services) -> Rc<Service> {
        if let Some(service) = SERVICE.with(|cell| cell.borrow().clone()) {
            return service;
        }
        let (states, commands) = services.audio.clone();
        let service = Rc::new(Service {
            state: RefCell::new(AudioState::default()),
            commands,
            media: RefCell::new(None),
            states: Cell::new(0),
            failures: Cell::new(0),
        });
        SERVICE.with(|cell| cell.replace(Some(service.clone())));
        // Weak: the thread-local owns the service.
        let (notified, failed) = (Rc::downgrade(&service), Rc::downgrade(&service));
        service.media.replace(Some(Media::new(
            services.media.clone(),
            move || {
                if let Some(service) = notified.upgrade() {
                    service.changed();
                }
            },
            move || {
                if let Some(service) = failed.upgrade() {
                    service.failed();
                }
            },
        )));
        let weak = Rc::downgrade(&service);
        bridge::follow(states, move |state: &AudioState| {
            let Some(service) = weak.upgrade() else {
                return;
            };
            if state.refused != service.state.borrow().refused {
                service.failed();
            }
            service.state.replace(state.clone());
            service.changed();
        });
        service
    }

    fn changed(&self) {
        self.states.set(self.states.get() + 1);
    }

    /// An action did not complete: the pages show the last state again, which puts a slider
    /// or a switch back, and say so.
    fn failed(&self) {
        self.failures.set(self.failures.get() + 1);
        self.changed();
    }

    fn command(&self, command: AudioCommand) {
        if self.commands.send(command).is_err() {
            tracing::warn!("the audio model ended; the command is dropped");
            self.failed();
        }
    }

    fn now(&self) -> Option<NowPlaying> {
        self.media.borrow().as_ref().and_then(|media| media.now())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Output,
    Input,
}

/// The range of an output's volume slider, whose widget the caller keeps: up to
/// [`AudioState::output_ceiling`], or to [`audio::MAX_PERCENT`] when the volume is above 100 %
/// already.
#[derive(Debug, Default)]
pub struct OutputRange {
    /// The device shown last, and the opt-in it was shown with.
    shown: (String, bool),
    wide: bool,
}

impl OutputRange {
    /// Shows the volume of `device`, an output of `state`, on `slider`.
    pub fn show(&mut self, ui: &mut Ui, slider: WidgetId, state: &AudioState, device: &Device) {
        let shown = (device.name.clone(), state.amplified);
        // Once wide, it stays so for the device: a slider dragged below 100 % does not change
        // its scale under the pointer.
        let kept = self.wide && self.shown == shown;
        self.wide = state.amplified || device.percent > 100.0 || kept;
        self.shown = shown;
        let top = if self.wide { audio::MAX_PERCENT } else { 100.0 };
        // Never refused: a slider, with one of two constant ranges.
        let _ = ui.set_range(slider, 0.0, top, 1.0);
        // As the sound server gives it, off the steps, as gtk_range_set_value keeps it.
        let _ = ui.set_exact_value(slider, device.percent);
    }
}

/// The volume to send for the person's change of `slider`, which shows `device`, an output of
/// `state`: as [`AudioState::output_percent`] gives it, with the slider put back when that is
/// lower than where it was moved.
pub fn output_percent(
    ui: &mut Ui,
    slider: WidgetId,
    state: &AudioState,
    device: &Device,
) -> Option<u32> {
    let wanted = ui.value(slider)?;
    let percent = state.output_percent(wanted, device.percent);
    if f64::from(percent) < wanted.round() {
        let _ = ui.set_exact_value(slider, f64::from(percent));
    }
    Some(percent)
}

/// One direction's widgets: a volume slider, a mute switch, and the devices when there are
/// several.
struct Channel {
    direction: Direction,
    section: WidgetId,
    /// None only if athanor-sal refused the slider's first range, which is a constant.
    slider: Option<WidgetId>,
    /// The output slider's range; the input's stays at 100 %.
    range: OutputRange,
    mute: WidgetId,
    /// The device rows, (name, button), and what they show, (name, label, in use).
    devices: Vec<(String, WidgetId)>,
    shown: Vec<(String, String, bool)>,
    /// The device the slider and the switch control.
    chosen: Option<String>,
}

impl Channel {
    fn build(
        ui: &mut Ui,
        parent: WidgetId,
        direction: Direction,
        state: &AudioState,
        kept: &[(String, String, bool)],
        title: impl Fn() -> TextStyle,
    ) -> Channel {
        let (heading, slider, mute) = match direction {
            Direction::Output => (tr("Output"), tr("Output volume"), tr("Mute output")),
            Direction::Input => (tr("Input"), tr("Input volume"), tr("Mute microphone")),
        };
        let section = column(ui, parent);
        let label = ui.add(section, Kind::Label(heading.clone()));
        ui.set_text_style(label, title());
        let slider = ui.slider(section, &slider, 0.0, 100.0, 1.0, 0.0);
        if let Some(id) = slider {
            // A drag goes on when the page is drawn again under it.
            ui.set_key(id, ("volume", &heading));
        }
        let mute = switch_row(ui, section, &mute, false);
        let shown = rows(direction.devices(state), direction.default(state), kept);
        let list = column(ui, section);
        let devices = shown
            .iter()
            .map(|(name, label, in_use)| {
                // Across the page, its text centred, as GTK's button with a label.
                let row = ui.add(list, Kind::Button(row_text(label, *in_use)));
                ui.set_key(row, name);
                ui.set_fill(row, true);
                (name.clone(), row)
            })
            .collect();
        Channel {
            direction,
            section,
            slider,
            range: OutputRange::default(),
            mute,
            devices,
            shown,
            chosen: None,
        }
    }

    /// Shows the device in use, and a row's new label or use in place. Whether the device rows
    /// must change, which the widgets cannot: a device came or went.
    fn show(&mut self, ui: &mut Ui, state: &AudioState) -> bool {
        let (devices, default) = (self.direction.devices(state), self.direction.default(state));
        let chosen = audio::chosen(devices, default).and_then(|index| devices.get(index));
        ui.set_visible(self.section, chosen.is_some());
        self.chosen = chosen.map(|device| device.name.clone());
        if let Some(device) = chosen {
            match (self.slider, self.direction) {
                (Some(slider), Direction::Output) => self.range.show(ui, slider, state, device),
                (Some(slider), Direction::Input) => {
                    // As the sound server gives it, off the steps, as gtk_range_set_value keeps
                    // it.
                    ui.set_exact_value(slider, device.percent);
                }
                (None, _) => {}
            }
            if ui.is_active(self.mute) != device.muted {
                ui.set_active(self.mute, device.muted);
            }
        }
        let rows = rows(devices, default, &self.shown);
        if !rows
            .iter()
            .map(|row| &row.0)
            .eq(self.shown.iter().map(|row| &row.0))
        {
            return true;
        }
        for ((_, button), (_, label, in_use)) in self.devices.iter().zip(&rows) {
            ui.set_text(*button, &row_text(label, *in_use));
        }
        self.shown = rows;
        false
    }

    /// The command for the person's `event` on this channel's widgets.
    fn command(&self, ui: &mut Ui, state: &AudioState, event: &Event) -> Option<AudioCommand> {
        let sink = self.direction == Direction::Output;
        match *event {
            Event::Changed(id) if Some(id) == self.slider => {
                let name = self.chosen.clone()?;
                let percent = if sink {
                    let device = state.outputs.iter().find(|device| device.name == name)?;
                    output_percent(ui, id, state, device)?
                } else {
                    // Clamped, so the cast cannot truncate; NaN is 0.
                    ui.value(id)?.clamp(0.0, 100.0).round() as u32
                };
                Some(AudioCommand::Volume {
                    sink,
                    name,
                    percent,
                })
            }
            Event::Toggled(id) if id == self.mute => Some(AudioCommand::Mute {
                sink,
                name: self.chosen.clone()?,
                on: ui.is_active(id),
            }),
            Event::Clicked(id) => {
                let (name, _) = self.devices.iter().find(|(_, button)| *button == id)?;
                Some(AudioCommand::Default {
                    sink,
                    name: name.clone(),
                })
            }
            _ => None,
        }
    }
}

impl Direction {
    fn devices(self, state: &AudioState) -> &[Device] {
        match self {
            Direction::Output => &state.outputs,
            Direction::Input => &state.inputs,
        }
    }

    fn default(self, state: &AudioState) -> Option<&str> {
        match self {
            Direction::Output => state.default_output.as_deref(),
            Direction::Input => state.default_input.as_deref(),
        }
    }
}

/// One playback stream's widgets: its application's name, a volume slider and a mute switch.
struct StreamRow {
    /// The stream shown; `None` for a row hidden since its stream left, kept for the next one.
    index: Option<u32>,
    /// The column of the row's widgets.
    row: WidgetId,
    /// The application's name, above the slider.
    name: WidgetId,
    /// None only if athanor-sal refused the slider's range, which is a constant.
    slider: Option<WidgetId>,
    mute: WidgetId,
}

/// The applications' playback streams, under their heading; hidden while none plays.
struct Streams {
    section: WidgetId,
    rows: Vec<StreamRow>,
}

impl StreamRow {
    /// A row at the end of `section`, for the stream `index`, which [`Streams::show`] fills.
    fn add(ui: &mut Ui, section: WidgetId, index: u32) -> StreamRow {
        let row = column(ui, section);
        ui.set_key(row, index);
        StreamRow {
            index: Some(index),
            row,
            name: ui.add(row, Kind::Label(String::new())),
            slider: ui.slider(row, "", 0.0, 100.0, 1.0, 0.0),
            mute: switch_row(ui, row, "", false),
        }
    }
}

impl Streams {
    /// The streams of `kept`, the rows on screen, come first, in their order.
    fn build(
        ui: &mut Ui,
        parent: WidgetId,
        state: &AudioState,
        kept: &[StreamRow],
        title: impl Fn() -> TextStyle,
    ) -> Streams {
        let section = column(ui, parent);
        let heading = ui.add(section, Kind::Label(tr("Applications")));
        ui.set_text_style(heading, title());
        let mut streams = Streams {
            section,
            rows: Vec::new(),
        };
        let mut playing = state.streams.clone();
        playing.sort_by_key(|stream| {
            let place = kept.iter().position(|row| row.index == Some(stream.index));
            place.unwrap_or(usize::MAX)
        });
        streams.show(ui, &playing);
        streams
    }

    /// Shows each stream's name, volume and mute in place. A stream that leaves hides its row,
    /// and one that comes takes a row hidden in an earlier turn or a new one at the end: the
    /// other rows, and the focus on any control, stay where they are, so a screen reader's own
    /// voice, which is a stream, moves nothing when it starts or stops. A row never passes from
    /// one stream to another in the same turn, where the focus on it would follow unannounced.
    fn show(&mut self, ui: &mut Ui, streams: &[Stream]) {
        let leaves_with_the_focus = self.rows.iter().any(|row| {
            ui.focus()
                .is_some_and(|id| id == row.mute || Some(id) == row.slider)
                && !streams.iter().any(|stream| Some(stream.index) == row.index)
        });
        if leaves_with_the_focus {
            // A press moves the focus to its control: it ends with the stream, or its release would
            // act on the next one in the row. When the keyboard moved the focus with the button
            // still down, the focus does not say where the press is: one on this row does not end,
            // and its release can still act on the next stream.
            ui.pointer_leave();
        }
        ui.set_visible(self.section, !streams.is_empty());
        for stream in streams {
            if self.rows.iter().any(|row| row.index == Some(stream.index)) {
                continue;
            }
            match self.rows.iter_mut().find(|row| row.index.is_none()) {
                Some(row) => {
                    row.index = Some(stream.index);
                    ui.set_key(row.row, stream.index);
                }
                None => self
                    .rows
                    .push(StreamRow::add(ui, self.section, stream.index)),
            }
        }
        for row in &mut self.rows {
            if row
                .index
                .is_some_and(|index| !streams.iter().any(|stream| stream.index == index))
            {
                row.index = None;
                // A stream that comes back with this number may take another row: two widgets
                // with one key would both lose the focus.
                ui.set_key(row.row, ("left", row.row));
            }
        }
        for row in &self.rows {
            let stream = row
                .index
                .and_then(|index| streams.iter().find(|stream| stream.index == index));
            ui.set_visible(row.row, stream.is_some());
            let Some(stream) = stream else {
                continue;
            };
            let (volume, mute) = stream_names(&stream.label);
            ui.set_text(row.name, &stream.label);
            ui.set_text(row.mute, &mute);
            if let Some(slider) = row.slider {
                ui.set_text(slider, &volume);
                ui.set_exact_value(slider, stream.percent);
            }
            if ui.is_active(row.mute) != stream.muted {
                ui.set_active(row.mute, stream.muted);
            }
        }
    }

    /// The command for the person's `event` on a stream's widgets.
    fn command(&self, ui: &Ui, event: &Event) -> Option<AudioCommand> {
        self.rows.iter().find_map(|row| match *event {
            Event::Changed(id) if Some(id) == row.slider => Some(AudioCommand::StreamVolume {
                index: row.index?,
                // Clamped, so the cast cannot truncate; NaN is 0.
                percent: ui.value(id)?.clamp(0.0, 100.0).round() as u32,
            }),
            Event::Toggled(id) if id == row.mute => Some(AudioCommand::StreamMute {
                index: row.index?,
                on: ui.is_active(id),
            }),
            _ => None,
        })
    }
}

/// A control of the page by what it does, which the page built again finds: a surface that
/// builds a new [`Ui`] for it, as the bar's popover that grows, gives it the keyboard again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Focused(Control);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Control {
    Volume(Direction),
    Mute(Direction),
    Device(Direction, String),
    StreamVolume(u32),
    StreamMute(u32),
    Previous,
    Play,
    Next,
}

/// The names of a stream's slider and mute switch, which assistive technologies read.
fn stream_names(application: &str) -> (String, String) {
    (
        tr_with("{application} volume", "application", application),
        tr_with("Mute {application}", "application", application),
    )
}

/// A device row's text: its label, and whether it is the one in use.
fn row_text(label: &str, in_use: bool) -> String {
    if in_use {
        tr_with("{device}, in use", "device", label)
    } else {
        label.to_owned()
    }
}

/// The device rows, (name, label, in use): one per device when there are several. Those of
/// `kept`, the rows on screen, keep their order, whatever the sound server's becomes, and a new
/// one is after them.
fn rows(
    devices: &[Device],
    default: Option<&str>,
    kept: &[(String, String, bool)],
) -> Vec<(String, String, bool)> {
    if devices.len() < 2 {
        return Vec::new();
    }
    let chosen = audio::chosen(devices, default);
    let mut rows: Vec<_> = devices
        .iter()
        .enumerate()
        .map(|(index, device)| {
            (
                device.name.clone(),
                device.label.clone(),
                chosen == Some(index),
            )
        })
        .collect();
    rows.sort_by_key(|(name, ..)| {
        let place = kept.iter().position(|(kept, ..)| kept == name);
        place.unwrap_or(usize::MAX)
    });
    rows
}

/// The icons of the media buttons, from the surface's icon theme at its scale.
pub struct MediaIcons {
    /// The side of the square each icon is drawn in, in logical pixels.
    pub size: f32,
    pub previous: Image,
    pub play: Image,
    pub pause: Image,
    pub next: Image,
}

impl MediaIcons {
    /// The icon names the surface looks up.
    pub const PREVIOUS: &'static str = "media-skip-backward-symbolic";
    pub const PLAY: &'static str = "media-playback-start-symbolic";
    pub const PAUSE: &'static str = "media-playback-pause-symbolic";
    pub const NEXT: &'static str = "media-skip-forward-symbolic";
}

struct MediaIds {
    column: WidgetId,
    title: WidgetId,
    artist: WidgetId,
    previous: WidgetId,
    play: WidgetId,
    next: WidgetId,
    /// The play and pause icons, which the play button swaps; none for text buttons.
    faces: Option<(Image, Image)>,
}

impl MediaIds {
    /// The track, the artist and the buttons, as a column under `page`.
    fn build(
        ui: &mut Ui,
        page: WidgetId,
        icons: Option<MediaIcons>,
        look: &Look,
        title: impl Fn() -> TextStyle,
    ) -> MediaIds {
        let column = column(ui, page);
        let track = ui.add(column, Kind::Label(String::new()));
        ui.set_text_style(track, title());
        let artist = ui.add(column, Kind::Label(String::new()));
        look.note(ui, artist);
        // Their texts change on their own, and the buttons below stay the same.
        ui.set_key(track, "track");
        ui.set_key(artist, "artist");
        // The buttons centred under the track, as the GTK box at `halign` Center: the middle of
        // a centre box, whose start is an empty place.
        let centre = ui.add(column, Kind::CenterBox);
        let start = ui.add(centre, Kind::Label(String::new()));
        ui.set_visible(start, false);
        let controls = ui.inline(centre, [0.0; 2]);
        let names = [tr("Previous track"), tr("Pause"), tr("Next track")];
        let (buttons, faces) = match icons {
            Some(icons) => {
                let size = icons.size;
                let [previous, play, next] = [
                    (&names[0], icons.previous),
                    (&names[1], icons.pause.clone()),
                    (&names[2], icons.next),
                ]
                .map(|(name, image)| ui.icon_button(controls, name, image, size, None));
                ([previous, play, next], Some((icons.play, icons.pause)))
            }
            None => (
                names
                    .each_ref()
                    .map(|name| ui.add(controls, Kind::Button(name.clone()))),
                None,
            ),
        };
        for (button, name) in buttons.iter().zip(&names) {
            ui.set_tooltip(*button, Some(name));
        }
        let [previous, play, next] = buttons;
        MediaIds {
            column,
            title: track,
            artist,
            previous,
            play,
            next,
            faces,
        }
    }
}

struct Ids {
    output: Channel,
    input: Channel,
    streams: Streams,
    /// None on a page built without the media controls.
    media: Option<MediaIds>,
    failure: Failure,
}

/// What the surface's button shows of the page.
pub struct Face {
    /// The icon of the device in use.
    pub icon: &'static str,
    /// Whether the media controls are final. The captures open the popover only then: a
    /// popover that grows after its first frame leaves its edge column stale in cosmic-comp at
    /// a fractional scale.
    pub settled: bool,
}

/// The audio page: one per surface, over the one model of the process. The surface adds it to
/// its widgets with [`Page::build`], calls [`Page::turn`] in each turn of its loop and hands it
/// every event with [`Page::event`].
pub struct Page {
    service: Rc<Service>,
    /// The state the page shows, and the last failure it said, or let go while off screen. One
    /// that comes with a rebuild waits for the page built again: the surface drops the old
    /// page's [`Ui`] unannounced.
    seen: (u64, u64),
    /// A failure's note is on screen: a page built again, while the old one is, shows it too.
    noted: bool,
    /// The page is on screen: built, and not closed or discarded since.
    shown: bool,
    /// The page builds the media controls.
    media: bool,
    ids: Option<Ids>,
}

impl Page {
    pub fn new(services: &Services) -> Page {
        Page {
            service: Service::get(services),
            seen: (0, 0),
            noted: false,
            shown: false,
            media: true,
            ids: None,
        }
    }

    /// The page without the media controls, as Settings' Sound page embeds it (SE10).
    pub fn without_media(services: &Services) -> Page {
        Page {
            media: false,
            ..Page::new(services)
        }
    }

    /// What the surface's button shows: `None` while there is no device at all, and then the
    /// surface hides its button.
    pub fn face(&self) -> Option<Face> {
        let state = self.service.state.borrow();
        let device = |direction: Direction| {
            let devices = direction.devices(&state);
            audio::chosen(devices, direction.default(&state)).and_then(|i| devices.get(i))
        };
        let icon = match (device(Direction::Output), device(Direction::Input)) {
            (Some(output), _) => audio::output_icon(output.percent, output.muted),
            (None, Some(input)) => audio::input_icon(input.muted),
            (None, None) => return None,
        };
        let settled = self
            .service
            .media
            .borrow()
            .as_ref()
            .is_none_or(|media| media.settled());
        Some(Face { icon, settled })
    }

    /// Adds the page's widgets as a column under `parent`, showing the models' state, and
    /// returns the column. `icons` draws the media buttons; without it they show their names.
    /// The artist and a failure's note are secondary lines of `look`.
    pub fn build(
        &mut self,
        ui: &mut Ui,
        parent: WidgetId,
        icons: Option<MediaIcons>,
        look: &Look,
    ) -> WidgetId {
        let title = || TextStyle {
            weight: 600,
            ..TextStyle::default()
        };
        let page = column(ui, parent);
        // While the page is on screen its rows keep their order.
        let kept = self.ids.take().filter(|_| self.shown);
        let kept = kept.as_ref();
        let (output, input) = {
            let state = self.service.state.borrow();
            let mut channel = |direction, kept: Option<&Channel>| {
                let kept = kept.map_or(&[][..], |channel| channel.shown.as_slice());
                Channel::build(ui, page, direction, &state, kept, title)
            };
            (
                channel(Direction::Output, kept.map(|ids| &ids.output)),
                channel(Direction::Input, kept.map(|ids| &ids.input)),
            )
        };
        let media = self
            .media
            .then(|| MediaIds::build(ui, page, icons, look, title));
        // The streams come last: their number changes with what plays, a screen reader's own
        // voice included, and before the media row they moved its buttons in the Tab order.
        let kept = kept.map_or(&[][..], |ids| ids.streams.rows.as_slice());
        let streams = Streams::build(ui, page, &self.service.state.borrow(), kept, title);
        let failure = Failure::new(ui, page, look);
        let now = (self.service.states.get(), self.service.failures.get());
        if self.shown && now.1 != self.seen.1 {
            self.noted |= failure.show(ui);
        } else if self.noted {
            failure.restore(ui);
        }
        self.ids = Some(Ids {
            output,
            input,
            streams,
            media,
            failure,
        });
        self.shown = true;
        self.seen = now;
        self.show(ui);
        page
    }

    /// Whether the models changed since the page last showed them: the surface calls
    /// [`Page::turn`] then.
    pub fn changed(&self) -> bool {
        (self.service.states.get(), self.service.failures.get()) != self.seen
    }

    /// Shows what changed since the last call: a new state, and a failure as the note under
    /// the page.
    pub fn turn(&mut self, ui: &mut Ui) -> Turn {
        let now = (self.service.states.get(), self.service.failures.get());
        if now == self.seen {
            return Turn::Unchanged;
        }
        if self.show(ui) {
            return Turn::Rebuild;
        }
        let failed = now.1 != self.seen.1;
        self.seen = now;
        if let (true, Some(ids)) = (failed, &self.ids) {
            self.noted |= ids.failure.show(ui);
        }
        Turn::Updated
    }

    /// The page left the screen: a note says nothing of the actions to come.
    pub fn closed(&mut self, ui: &mut Ui) {
        self.discarded();
        if let Some(ids) = &self.ids {
            ids.failure.hide(ui);
        }
    }

    /// The surface that showed the page closed: a page built again shows no note.
    pub fn discarded(&mut self) {
        self.noted = false;
        self.shown = false;
    }

    /// Takes `event` if it is one of the page's widgets': whether it was.
    pub fn event(&mut self, ui: &mut Ui, event: &Event) -> bool {
        let Some(ids) = &self.ids else {
            return false;
        };
        let command = {
            let state = self.service.state.borrow();
            [&ids.output, &ids.input]
                .into_iter()
                .find_map(|channel| channel.command(ui, &state, event))
                .or_else(|| ids.streams.command(ui, event))
        };
        if let Some(command) = command {
            self.service.command(command);
            return true;
        }
        let Some(media) = &ids.media else {
            return false;
        };
        let command = match *event {
            Event::Clicked(id) if id == media.previous => MediaCommand::Previous,
            Event::Clicked(id) if id == media.play => MediaCommand::PlayPause,
            Event::Clicked(id) if id == media.next => MediaCommand::Next,
            _ => return false,
        };
        if let Some(media) = self.service.media.borrow().as_ref() {
            media.command(command);
        }
        true
    }

    /// The control that has the keyboard, by what it does; `None` for none of the page's.
    pub fn focused(&self, ui: &Ui) -> Option<Focused> {
        let (ids, focus) = (self.ids.as_ref()?, ui.focus()?);
        let channel = [&ids.output, &ids.input].into_iter().find_map(|channel| {
            let direction = channel.direction;
            if channel.slider == Some(focus) {
                return Some(Control::Volume(direction));
            }
            if channel.mute == focus {
                return Some(Control::Mute(direction));
            }
            let (name, _) = channel.devices.iter().find(|(_, row)| *row == focus)?;
            Some(Control::Device(direction, name.clone()))
        });
        let stream = || {
            ids.streams.rows.iter().find_map(|row| {
                let index = row.index?;
                if row.slider == Some(focus) {
                    Some(Control::StreamVolume(index))
                } else {
                    (row.mute == focus).then_some(Control::StreamMute(index))
                }
            })
        };
        let media = || {
            let media = ids.media.as_ref()?;
            [
                (media.previous, Control::Previous),
                (media.play, Control::Play),
                (media.next, Control::Next),
            ]
            .into_iter()
            .find_map(|(id, control)| (id == focus).then_some(control))
        };
        channel.or_else(stream).or_else(media).map(Focused)
    }

    /// The widget of `focused` in the page as built now, if it still has one.
    pub fn widget(&self, focused: &Focused) -> Option<WidgetId> {
        let ids = self.ids.as_ref()?;
        let channel = |direction| match direction {
            Direction::Output => &ids.output,
            Direction::Input => &ids.input,
        };
        let stream = |index| ids.streams.rows.iter().find(|row| row.index == Some(index));
        match &focused.0 {
            Control::Volume(direction) => channel(*direction).slider,
            Control::Mute(direction) => Some(channel(*direction).mute),
            Control::Device(direction, name) => channel(*direction)
                .devices
                .iter()
                .find(|(device, _)| device == name)
                .map(|(_, row)| *row),
            Control::StreamVolume(index) => stream(*index)?.slider,
            Control::StreamMute(index) => Some(stream(*index)?.mute),
            Control::Previous => Some(ids.media.as_ref()?.previous),
            Control::Play => Some(ids.media.as_ref()?.play),
            Control::Next => Some(ids.media.as_ref()?.next),
        }
    }

    /// Shows the models' state. Whether the device rows must change.
    fn show(&mut self, ui: &mut Ui) -> bool {
        let Some(ids) = &mut self.ids else {
            return false;
        };
        let state = self.service.state.borrow();
        let output = ids.output.show(ui, &state);
        let input = ids.input.show(ui, &state);
        ids.streams.show(ui, &state.streams);
        let rebuild = output || input;
        let Some(media) = &ids.media else {
            return rebuild;
        };
        let now = self.service.now();
        ui.set_visible(media.column, now.is_some());
        if let Some(now) = now {
            ui.set_text(media.title, &now.track.title);
            ui.set_text(media.artist, now.track.artist.as_deref().unwrap_or(""));
            ui.set_visible(media.artist, now.track.artist.is_some());
            let name = if now.playing { tr("Pause") } else { tr("Play") };
            ui.set_text(media.play, &name);
            ui.set_tooltip(media.play, Some(&name));
            if let Some((play, pause)) = &media.faces {
                let face = if now.playing { pause } else { play };
                ui.set_image(media.play, Some(face.clone()));
            }
            ui.set_sensitive(media.previous, now.can_previous);
            ui.set_sensitive(media.next, now.can_next);
        }
        rebuild
    }
}

#[cfg(test)]
mod tests {
    use athanor_sal::{Key, PointerButton, Theme};

    use super::*;
    use crate::sal::{middle, road};

    fn page() -> (Page, mpsc::UnboundedReceiver<AudioCommand>) {
        let (commands, received) = mpsc::unbounded_channel();
        let service = Rc::new(Service {
            state: RefCell::new(AudioState::default()),
            commands,
            media: RefCell::new(None),
            states: Cell::new(0),
            failures: Cell::new(0),
        });
        let page = Page {
            service,
            seen: (0, 0),
            noted: false,
            shown: false,
            media: true,
            ids: None,
        };
        (page, received)
    }

    fn stream(index: u32, label: &str, percent: f64, muted: bool) -> Stream {
        Stream {
            index,
            label: label.into(),
            percent,
            muted,
        }
    }

    fn publish(page: &Page, state: AudioState) {
        let service = &page.service;
        if state.refused != service.state.borrow().refused {
            service.failed();
        }
        service.state.replace(state);
        service.changed();
    }

    fn device(name: &str, percent: f64, muted: bool) -> Device {
        Device {
            name: name.into(),
            label: name.to_uppercase(),
            percent,
            muted,
            balance: Some(0.0),
            card: None,
        }
    }

    fn speakers_and_headset() -> AudioState {
        AudioState {
            outputs: vec![
                device("speakers", 40.0, false),
                device("headset", 70.0, true),
            ],
            inputs: vec![device("mic", 55.0, false)],
            default_output: Some("headset".into()),
            default_input: None,
            settled: true,
            ..AudioState::default()
        }
    }

    fn label(ui: &Ui, id: WidgetId) -> &str {
        match &ui.widget(id).kind {
            Kind::Label(text) | Kind::Button(text) => text,
            _ => "",
        }
    }

    /// CC5's opt-in moves the end of the output's slider alone. Without it a volume amplified
    /// elsewhere is shown, and the slider lowers it and never raises it.
    #[test]
    fn the_output_slider_goes_above_100_only_with_the_opt_in() {
        let (mut page, mut received) = page();
        let mut state = speakers_and_headset();
        publish(&page, state.clone());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        let ids = page.ids.as_ref().expect("built");
        let output = ids.output.slider.expect("the output's slider");
        let input = ids.input.slider.expect("the input's slider");
        // Moves a slider as the person does: the volume sent, and where the slider is then.
        let mut slide = |page: &mut Page, ui: &mut Ui, slider, to| {
            let event = ui.set_value(slider, to).expect("the slider moves");
            assert!(page.event(ui, &event));
            let Ok(AudioCommand::Volume { percent, .. }) = received.try_recv() else {
                panic!("a volume is sent");
            };
            (percent, ui.value(slider))
        };
        assert_eq!(slide(&mut page, &mut ui, output, 140.0), (100, Some(100.0)));
        assert_eq!(slide(&mut page, &mut ui, input, 140.0), (100, Some(100.0)));

        // The opt-in is turned on in Settings: the slider follows in place.
        state.amplified = true;
        publish(&page, state.clone());
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert_eq!(ui.value(output), Some(70.0), "the volume stays");
        assert_eq!(slide(&mut page, &mut ui, output, 140.0), (140, Some(140.0)));
        assert_eq!(slide(&mut page, &mut ui, output, 400.0), (150, Some(150.0)));
        assert_eq!(slide(&mut page, &mut ui, input, 140.0), (100, Some(100.0)));

        // It is turned off with the headset at 130 %.
        state.amplified = false;
        state.outputs[1].percent = 130.0;
        publish(&page, state.clone());
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert_eq!(ui.value(output), Some(130.0), "shown as it is");
        assert_eq!(slide(&mut page, &mut ui, output, 145.0), (130, Some(130.0)));
        assert_eq!(slide(&mut page, &mut ui, output, 90.0), (90, Some(90.0)));
        // The server reports it: the slider keeps its scale, and still stops at 100 %.
        state.outputs[1].percent = 90.0;
        publish(&page, state.clone());
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert_eq!(ui.value(output), Some(90.0));
        assert_eq!(slide(&mut page, &mut ui, output, 120.0), (100, Some(100.0)));

        // Another output: 100 % is the slider's end again.
        state.default_output = Some("speakers".into());
        publish(&page, state);
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        ui.set_value(output, 120.0);
        assert_eq!(ui.value(output), Some(100.0));
    }

    /// A stream that comes or goes moves no focus: the rows follow in place, the page is not
    /// built again, and a row hidden when its stream left serves the next one.
    #[test]
    fn a_stream_that_comes_or_goes_keeps_the_focus_where_it_is() {
        let (mut page, _) = page();
        let mut state = AudioState {
            streams: vec![stream(7, "Music", 60.0, false)],
            ..speakers_and_headset()
        };
        publish(&page, state.clone());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        ui.layout();
        let ids = page.ids.as_ref().expect("built");
        let (mute, music) = (ids.input.mute, ids.streams.rows[0].slider);
        for focus in [Some(mute), music] {
            ui.set_focus(focus);
            assert_eq!(ui.focus(), focus);
            // A screen reader starts to speak: its voice is a new stream.
            state
                .streams
                .push(stream(64, "speech-dispatcher-espeak-ng", 100.0, false));
            publish(&page, state.clone());
            assert_eq!(page.turn(&mut ui), Turn::Updated);
            ui.layout();
            assert_eq!(ui.focus(), focus, "the focus stays as a stream comes");
            state.streams.pop();
            publish(&page, state.clone());
            assert_eq!(page.turn(&mut ui), Turn::Updated);
            assert_eq!(ui.focus(), focus, "and as it goes");
        }
        let rows = &page.ids.as_ref().expect("built").streams.rows;
        assert_eq!(
            rows.len(),
            2,
            "the row of the stream that left serves the next"
        );
        assert!(!ui.is_visible(rows[1].row));

        // A player that opens a new stream for its next track: the old one leaves as the new
        // one comes, in one state. The focus leaves the hidden row rather than stay on a slider
        // that would now set another stream's volume.
        ui.set_focus(music);
        state.streams = vec![stream(9, "Music", 60.0, false)];
        publish(&page, state);
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        let rows = &page.ids.as_ref().expect("built").streams.rows;
        assert!(
            !ui.is_visible(rows[0].row),
            "the row of the stream that left"
        );
        assert_ne!(ui.focus(), music);
        assert_eq!(
            rows[1].index,
            Some(9),
            "the row hidden a turn before serves it"
        );
        assert!(ui.is_visible(rows[1].row));
    }

    /// The person's action on the row of a stream that left reaches no stream: the row waits,
    /// hidden, for the next one.
    #[test]
    fn a_row_freed_by_its_stream_sends_no_command() {
        let (mut page, mut received) = page();
        let mut state = AudioState {
            streams: vec![stream(7, "Music", 60.0, false)],
            ..speakers_and_headset()
        };
        publish(&page, state.clone());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        let row = &page.ids.as_ref().expect("built").streams.rows[0];
        let (slider, mute) = (row.slider.expect("the slider"), row.mute);
        state.streams.clear();
        publish(&page, state);
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert_eq!(
            page.ids.as_ref().expect("built").streams.rows[0].index,
            None
        );
        for event in [Event::Changed(slider), Event::Toggled(mute)] {
            assert!(!page.event(&mut ui, &event), "{event:?} is no one's");
        }
        assert!(received.try_recv().is_err(), "no command");
    }

    /// A surface that builds the page again in a new `Ui`, as the bar's popover that grows when
    /// a stream comes, finds the control the keyboard was on by what it does.
    #[test]
    fn the_focused_control_is_found_in_the_page_built_again() {
        let (mut page, _) = page();
        let mut state = AudioState {
            streams: vec![stream(7, "Music", 60.0, false)],
            ..speakers_and_headset()
        };
        publish(&page, state.clone());
        let mut old = Ui::new("Sound", Theme::default(), false);
        page.build(&mut old, Ui::ROOT, None, &Look::plain());
        let ids = page.ids.as_ref().expect("built");
        let media = ids.media.as_ref().expect("built with the media row");
        old.set_visible(media.column, true);
        let controls = [
            Some(ids.input.mute),
            ids.output.slider,
            ids.output.devices.get(1).map(|(_, row)| *row),
            ids.streams.rows[0].slider,
            Some(ids.streams.rows[0].mute),
            Some(media.next),
        ];
        let mut kept = Vec::new();
        for control in controls {
            old.set_focus(control);
            kept.push(page.focused(&old).expect("a control of the page"));
        }
        state
            .streams
            .insert(0, stream(64, "speech-dispatcher-espeak-ng", 100.0, false));
        publish(&page, state);
        let mut new = Ui::new("Sound", Theme::default(), false);
        page.build(&mut new, Ui::ROOT, None, &Look::plain());
        let media = page.ids.as_ref().and_then(|ids| ids.media.as_ref());
        new.set_visible(media.expect("built with the media row").column, true);
        for focused in &kept {
            let widget = page.widget(focused).expect("found again");
            new.set_focus(Some(widget));
            assert_eq!(page.focused(&new).as_ref(), Some(focused));
        }
    }

    /// The media row keeps its place in the Tab order whatever plays: a screen reader's own
    /// voice is a stream too, and the streams come after the row.
    #[test]
    fn the_streams_come_after_the_media_row() {
        let (mut page, _) = page();
        publish(
            &page,
            AudioState {
                streams: vec![stream(7, "speech-dispatcher-espeak-ng", 100.0, false)],
                ..speakers_and_headset()
            },
        );
        let mut ui = Ui::new("Sound", Theme::default(), false);
        let column = page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        let ids = page.ids.as_ref().expect("built");
        let media = ids.media.as_ref().expect("built with the media row").column;
        let children = &ui.widget(column).children;
        let at = |id| children.iter().position(|&child| child == id);
        let (media, streams) = (at(media), at(ids.streams.section));
        assert!(media.is_some() && streams.is_some(), "both in the page");
        assert!(media < streams, "the media row first");
    }

    #[test]
    fn the_device_rows_fill_the_page_and_the_media_controls_are_centred() {
        let (mut page, _) = page();
        publish(&page, speakers_and_headset());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        ui.min_width = 400.0;
        let column = page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        let Some(media) = &ids.media else {
            unreachable!("built with the media controls");
        };
        ui.set_visible(media.column, true);
        ui.layout();
        let width = ui.widget(column).rect.w;
        for (_, row) in &ids.output.devices {
            assert_eq!(
                ui.widget(*row).rect.w,
                width,
                "a device row across the page"
            );
        }
        let (first, last) = (ui.widget(media.previous).rect, ui.widget(media.next).rect);
        let media = ui.widget(media.column).rect;
        let middle = (first.x + last.x + last.w) / 2.0;
        assert!(
            (middle - (media.x + media.w / 2.0)).abs() < 0.5,
            "the controls centred"
        );
    }

    /// The buttons act on the player, whatever it plays.
    #[test]
    fn the_next_track_leaves_the_media_buttons_the_same() {
        crate::sal::keeps_its_controls(|next| {
            let (mut page, _) = page();
            let mut ui = Ui::new("Sound", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, None, &Look::plain());
            let media = page.ids.and_then(|ids| ids.media).expect("the media row");
            let (track, artist) = if next {
                ("Second song", "Another artist")
            } else {
                ("First song", "An artist")
            };
            ui.set_text(media.title, track);
            ui.set_text(media.artist, artist);
            ui.set_visible(media.column, true);
            let buttons = vec![media.previous, media.play, media.next];
            for &button in &buttons {
                ui.set_sensitive(button, true);
            }
            (ui, buttons)
        });
    }

    #[test]
    fn a_drag_of_a_volume_goes_on_when_the_page_is_drawn_again() {
        for output in [true, false] {
            crate::sal::keeps_a_drag(|| {
                let (mut page, _) = page();
                let mut ui = Ui::new("Sound", Theme::default(), false);
                page.build(&mut ui, Ui::ROOT, None, &Look::plain());
                let ids = page.ids.expect("built");
                let channel = if output { ids.output } else { ids.input };
                ui.set_visible(channel.section, true);
                (ui, channel.slider.expect("a slider"))
            });
        }
    }

    /// With no application playing, the streams' section is hidden and takes no room: the bar's
    /// and the control center's pages look as they did before it.
    #[test]
    fn with_no_stream_the_section_is_hidden_and_takes_no_room() {
        let (mut page, _) = page();
        publish(&page, speakers_and_headset());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        let Some(media) = &ids.media else {
            unreachable!("built with the media controls");
        };
        ui.set_visible(media.column, true);
        ui.layout();
        assert!(!ui.is_visible(ids.streams.section));
        let rect = |id| ui.widget(id).rect;
        let (output, input) = (rect(ids.output.section), rect(ids.input.section));
        let gap = input.y - (output.y + output.h);
        assert_eq!(
            rect(media.column).y - (input.y + input.h),
            gap,
            "no room between"
        );
    }

    #[test]
    fn each_stream_has_its_volume_and_mute_and_a_new_one_takes_a_row_in_place() {
        let (mut page, mut received) = page();
        let mut state = AudioState {
            streams: vec![
                stream(7, "Music", 60.0, false),
                stream(9, "Browser", 30.0, true),
            ],
            ..speakers_and_headset()
        };
        publish(&page, state.clone());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        assert!(ui.is_visible(ids.streams.section));
        let rows = &ids.streams.rows;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].slider.and_then(|s| ui.value(s)), Some(60.0));
        assert!(ui.is_active(rows[1].mute));
        let (slider, mute) = (rows[0].slider, rows[1].mute);

        let event = slider
            .and_then(|s| ui.set_value(s, 25.0))
            .expect("the slider moves");
        assert!(page.event(&mut ui, &event));
        assert_eq!(
            received.try_recv().ok(),
            Some(AudioCommand::StreamVolume {
                index: 7,
                percent: 25
            })
        );
        let event = ui.activate(mute).expect("the switch turns");
        assert!(page.event(&mut ui, &event));
        assert_eq!(
            received.try_recv().ok(),
            Some(AudioCommand::StreamMute {
                index: 9,
                on: false
            })
        );

        // A volume set elsewhere changes the widgets; a stream that comes changes the rows.
        state.streams[0].percent = 40.0;
        publish(&page, state.clone());
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert_eq!(slider.and_then(|s| ui.value(s)), Some(40.0));

        // A new name, or the same streams in another order, keeps the rows: the bar's popover
        // stays open, and the widgets take the new name.
        state.streams[0].label = "Next track".into();
        state.streams.reverse();
        publish(&page, state.clone());
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        let row = &ids.streams.rows[0];
        assert_eq!(label(&ui, row.name), "Next track");
        assert!(matches!(
            &ui.widget(row.mute).kind,
            Kind::Switch { label, .. } if label == "Mute Next track"
        ));
        state.streams.reverse();
        state.streams.push(stream(11, "Call", 100.0, false));
        publish(&page, state);
        assert_eq!(page.turn(&mut ui), Turn::Updated);
    }

    /// Settings' Sound page embeds the page without the media controls (SE10).
    #[test]
    fn a_page_without_media_builds_no_media_controls() {
        let built = |media: bool| {
            let (mut page, _) = page();
            page.media = media;
            publish(&page, speakers_and_headset());
            let mut ui = Ui::new("Sound", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, None, &Look::plain());
            let built = page.ids.as_ref().map(|ids| ids.media.is_some());
            (built, ui.len())
        };
        let (with, without) = (built(true), built(false));
        assert_eq!((with.0, without.0), (Some(true), Some(false)));
        // The column, the track, the artist, the centre box, its empty start, the button row
        // and the three buttons.
        assert_eq!(with.1 - without.1, 9, "no media widget is built");
    }

    #[test]
    fn the_page_shows_the_device_in_use_and_the_others_as_rows() {
        let (mut page, _) = page();
        assert!(
            page.face().is_none(),
            "no device: the surface hides its button"
        );
        publish(&page, speakers_and_headset());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        let out = &ids.output;
        assert_eq!(out.slider.and_then(|s| ui.value(s)), Some(70.0));
        assert!(ui.is_active(out.mute));
        let rows: Vec<_> = out.devices.iter().map(|(_, id)| label(&ui, *id)).collect();
        assert_eq!(rows, ["SPEAKERS", "HEADSET, in use"]);
        assert!(ids.input.devices.is_empty(), "one input: no rows");
        assert_eq!(ids.input.slider.and_then(|s| ui.value(s)), Some(55.0));
        assert!(
            ids.media
                .as_ref()
                .is_some_and(|media| !ui.is_visible(media.column)),
            "no player"
        );
        assert_eq!(
            page.face().map(|f| f.icon),
            Some("audio-volume-muted-symbolic")
        );

        // A volume step changes the widgets; a device that leaves changes the rows.
        let mut state = speakers_and_headset();
        state.outputs[1].percent = 80.0;
        publish(&page, state.clone());
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        state.outputs.remove(0);
        publish(&page, state);
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
    }

    /// A row whose device comes into use, or takes a new label, is set in place, which keeps
    /// the keyboard focus on the row the person just pressed; a device that comes or goes
    /// builds the rows again (#1248).
    #[test]
    fn a_device_in_use_keeps_the_rows_and_a_new_device_rebuilds_them() {
        let texts = |page: &Page, ui: &Ui| -> Vec<String> {
            let devices = page.ids.as_ref().map_or(&[][..], |ids| &ids.output.devices);
            devices
                .iter()
                .map(|(_, id)| label(ui, *id).to_owned())
                .collect()
        };
        let build = |page: &mut Page| {
            let mut ui = Ui::new("Sound", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, None, &Look::plain());
            ui
        };
        let (mut page, mut received) = page();
        publish(&page, speakers_and_headset());
        let mut ui = build(&mut page);
        let headset = page.ids.as_ref().map(|ids| ids.output.devices[1].1);

        let mut state = speakers_and_headset();
        state.default_output = Some("speakers".into());
        state.outputs[1].label = "Headset".into();
        publish(&page, state.clone());
        assert_eq!(
            page.turn(&mut ui),
            Turn::Updated,
            "only the rows' state changed"
        );
        assert_eq!(texts(&page, &ui), ["SPEAKERS, in use", "Headset"]);
        assert_eq!(
            page.ids.as_ref().map(|ids| ids.output.devices[1].1),
            headset
        );
        let event = headset
            .and_then(|row| ui.activate(row))
            .expect("a row is clicked");
        assert!(page.event(&mut ui, &event));
        assert!(matches!(
            received.try_recv(),
            Ok(AudioCommand::Default { sink: true, name }) if name == "headset"
        ));

        let mut added = state.clone();
        added.outputs.push(device("hdmi", 50.0, false));
        let mut removed = added.clone();
        removed.outputs.remove(1);
        for (now, why) in [(added, "a device came"), (removed, "a device left")] {
            publish(&page, now);
            assert_eq!(page.turn(&mut ui), Turn::Rebuild, "{why}");
            ui = build(&mut page);
        }
    }

    fn built(state: AudioState, row: fn(&Ids) -> WidgetId) -> (Ui, WidgetId) {
        let (mut page, _) = page();
        publish(&page, state);
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        let row = row(page.ids.as_ref().expect("built"));
        (ui, row)
    }

    /// A device's row, and `later` the same one with another above it.
    fn device_row(later: bool) -> (Ui, WidgetId) {
        let mut state = speakers_and_headset();
        if later {
            state.outputs.insert(0, device("hdmi", 50.0, false));
            state.default_output = Some("hdmi".into());
        }
        built(state, |ids| {
            let headset = ids.output.devices.iter().find(|d| d.0 == "headset");
            headset.expect("the headset's row").1
        })
    }

    /// The button of the second of two streams of one application, and `later` with a third
    /// above them.
    fn stream_row(later: bool) -> (Ui, WidgetId) {
        let mut streams = vec![
            stream(7, "Browser", 60.0, false),
            stream(9, "Browser", 30.0, false),
        ];
        if later {
            streams.insert(0, stream(5, "Browser", 50.0, false));
        }
        let state = AudioState {
            streams,
            ..speakers_and_headset()
        };
        built(state, |ids| {
            let second = ids.streams.rows.iter().find(|r| r.index == Some(9));
            second.expect("the second tab's row").mute
        })
    }

    /// A row is its device's, and a stream's controls are that stream's, even with two of one
    /// application: the focus, a held Space and a press stay on it when another comes above.
    #[test]
    fn a_device_and_a_stream_keep_what_the_person_began_on_their_rows() {
        crate::sal::keeps_a_row(device_row);
        crate::sal::keeps_a_row(stream_row);
    }

    /// The same in the bar's popover, which is drawn again as a popover opened anew.
    #[test]
    fn a_popover_keeps_what_the_person_began_on_a_device_and_a_stream() {
        road::on_shell(
            "sal::audio::tests::a_popover_keeps_what_the_person_began_on_a_device_and_a_stream",
            |shell| {
                road::keeps_a_row(shell, device_row);
                road::keeps_a_row(shell, stream_row);
            },
        );
    }

    /// A press or a Space held on a stream's control ends when the stream leaves: the stream that
    /// takes its row, in the same place, hears nothing of the release, nor does it when the page
    /// is built again in between.
    #[test]
    fn what_began_on_a_stream_that_left_does_not_reach_the_next_one_in_its_row() {
        #[derive(Clone, Copy, Debug)]
        enum Began {
            Space,
            Press,
            Drag,
        }
        for began in [Began::Space, Began::Press, Began::Drag] {
            for built_again in [false, true] {
                let (mut page, mut received) = page();
                let mut state = AudioState {
                    streams: vec![stream(7, "Browser", 60.0, false)],
                    ..speakers_and_headset()
                };
                publish(&page, state.clone());
                let mut ui = Ui::new("Sound", Theme::default(), false);
                page.build(&mut ui, Ui::ROOT, None, &Look::plain());
                ui.layout();
                let control = |page: &Page| {
                    let row = &page.ids.as_ref().expect("built").streams.rows[0];
                    match began {
                        Began::Drag => row.slider.expect("the stream's slider"),
                        Began::Space | Began::Press => row.mute,
                    }
                };
                let first = control(&page);
                let (x, y) = middle(&ui, first);
                if let Began::Space = began {
                    ui.set_focus(Some(first));
                    assert_eq!(ui.key(Key::Text(" ".into())), None);
                } else {
                    // The volume the press itself sets is the first stream's.
                    ui.pointer_press(x, y, PointerButton::Primary);
                }
                assert_eq!(ui.focus(), Some(first));

                for streams in [vec![], vec![stream(9, "Browser", 30.0, false)]] {
                    state.streams = streams;
                    publish(&page, state.clone());
                    assert_eq!(page.turn(&mut ui), Turn::Updated);
                    ui.layout();
                }
                assert_eq!(control(&page), first, "the same row");
                assert_eq!(middle(&ui, first), (x, y), "in the same place");
                if built_again {
                    let mut new = Ui::new("Sound", Theme::default(), false);
                    page.build(&mut new, Ui::ROOT, None, &Look::plain());
                    new.carry(&ui);
                    new.layout();
                    ui = new;
                }
                let (x, y) = middle(&ui, control(&page));
                let events = match began {
                    Began::Space => [None, ui.release_key(Key::Text(" ".into()))],
                    Began::Press | Began::Drag => [
                        ui.pointer_motion(x + 3.0, y),
                        ui.pointer_release(x + 3.0, y, PointerButton::Primary),
                    ],
                };
                for event in events.iter().flatten() {
                    page.event(&mut ui, event);
                }
                let sent = received.try_recv().ok();
                assert_eq!(sent, None, "{began:?}, built again: {built_again}");
            }
        }
    }

    /// A row hidden when its stream left is another stream's afterwards: the page built again
    /// finds what the person began on it as that one's, also when the row that stream had before
    /// is still there, hidden.
    #[test]
    fn a_row_taken_by_another_stream_is_no_longer_the_first_ones() {
        let (mut page, mut received) = page();
        let mut state = AudioState {
            streams: vec![
                stream(7, "Browser", 60.0, false),
                stream(9, "Browser", 30.0, false),
            ],
            ..speakers_and_headset()
        };
        publish(&page, state.clone());
        let mut old = Ui::new("Sound", Theme::default(), false);
        page.build(&mut old, Ui::ROOT, None, &Look::plain());
        for streams in [vec![], vec![stream(9, "Browser", 30.0, false)]] {
            state.streams = streams;
            publish(&page, state.clone());
            assert_eq!(page.turn(&mut old), Turn::Updated);
        }
        let mute = |page: &Page| page.ids.as_ref().expect("built").streams.rows[0].mute;
        old.set_focus(Some(mute(&page)));
        assert_eq!(old.key(Key::Text(" ".into())), None);
        // The page is built again with the stream 9 alone: the held Space is still on it.
        state.outputs.push(device("hdmi", 50.0, false));
        publish(&page, state);
        assert_eq!(page.turn(&mut old), Turn::Rebuild);
        let mut new = Ui::new("Sound", Theme::default(), false);
        page.build(&mut new, Ui::ROOT, None, &Look::plain());
        new.carry(&old);
        let event = new.release_key(Key::Text(" ".into()));
        assert_eq!(event, Some(Event::Toggled(mute(&page))));
        assert!(event.is_some_and(|event| page.event(&mut new, &event)));
        assert_eq!(
            received.try_recv().ok(),
            Some(AudioCommand::StreamMute { index: 9, on: true })
        );
    }

    /// The sound server lists devices and streams as it likes. While the page is on screen its
    /// rows stay where they are all the same, and a new one comes after them; the next opening
    /// has the server's order.
    #[test]
    fn the_rows_stay_in_place_until_the_next_opening() {
        let order = |page: &Page| {
            let ids = page.ids.as_ref().expect("built");
            let devices = ids.output.devices.iter().map(|(name, _)| name.clone());
            let streams = ids.streams.rows.iter().filter_map(|row| row.index);
            (devices.collect::<Vec<_>>(), streams.collect::<Vec<_>>())
        };
        let shown = |devices: &[&str], streams: &[u32]| {
            let devices = devices.iter().map(|&name| name.to_owned());
            (devices.collect::<Vec<_>>(), streams.to_vec())
        };
        let build = |page: &mut Page| {
            let mut ui = Ui::new("Sound", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, None, &Look::plain());
            ui
        };
        let (mut page, _) = page();
        let mut state = AudioState {
            streams: vec![
                stream(7, "Music", 60.0, false),
                stream(9, "Browser", 30.0, false),
            ],
            ..speakers_and_headset()
        };
        publish(&page, state.clone());
        let mut ui = build(&mut page);
        state.outputs.reverse();
        state.streams.reverse();
        publish(&page, state.clone());
        assert_eq!(page.turn(&mut ui), Turn::Updated, "another order");
        assert_eq!(order(&page), shown(&["speakers", "headset"], &[7, 9]));
        let headset = page.ids.as_ref().expect("built").output.devices[1].1;
        assert_eq!(label(&ui, headset), "HEADSET, in use");

        state.outputs.insert(0, device("hdmi", 50.0, false));
        state.streams.insert(0, stream(5, "Call", 50.0, false));
        publish(&page, state);
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
        build(&mut page);
        assert_eq!(
            order(&page),
            shown(&["speakers", "headset", "hdmi"], &[7, 9, 5])
        );

        page.discarded();
        build(&mut page);
        assert_eq!(
            order(&page),
            shown(&["hdmi", "headset", "speakers"], &[5, 9, 7])
        );
    }

    /// The surface polls the page at each turn of its loop (#2009). A state the model's
    /// follower applies after the surface's turn, as a new default sink once the bar woke
    /// first, is shown at the next turn, and the person's actions then go to the new sink.
    #[test]
    fn a_state_applied_after_the_surfaces_turn_is_shown_at_the_next_one() {
        let (mut page, mut received) = page();
        let mut state = speakers_and_headset();
        state.default_output = Some("speakers".into());
        publish(&page, state.clone());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        assert!(!page.changed(), "built on the last state");
        assert_eq!(
            page.turn(&mut ui),
            Turn::Unchanged,
            "the bar woke before the follower ran"
        );

        state.default_output = Some("headset".into());
        publish(&page, state);
        assert!(page.changed(), "the follower applied the new default sink");
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(!page.changed());
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        let (slider, mute) = (ids.output.slider, ids.output.mute);
        assert_eq!(slider.and_then(|s| ui.value(s)), Some(70.0));
        assert!(ui.is_active(mute), "the headset is muted");
        let event = ui.activate(mute).expect("the switch turns");
        assert!(page.event(&mut ui, &event));
        assert!(matches!(
            received.try_recv(),
            Ok(AudioCommand::Mute { sink: true, name, on: false }) if name == "headset"
        ));
    }

    #[test]
    fn the_persons_actions_go_to_the_device_in_use() {
        let (mut page, mut received) = page();
        publish(&page, speakers_and_headset());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        let Some(ids) = &page.ids else {
            unreachable!("built");
        };
        let (slider, mute, speakers) =
            (ids.output.slider, ids.output.mute, ids.output.devices[0].1);
        let note = ids.failure.note;

        let event = slider
            .and_then(|s| ui.set_value(s, 25.0))
            .expect("the slider moves");
        assert!(page.event(&mut ui, &event));
        assert!(matches!(
            received.try_recv(),
            Ok(AudioCommand::Volume { sink: true, name, percent: 25 }) if name == "headset"
        ));
        let event = ui.activate(mute).expect("the switch turns");
        assert!(page.event(&mut ui, &event));
        assert!(matches!(
            received.try_recv(),
            Ok(AudioCommand::Mute { sink: true, name, on: false }) if name == "headset"
        ));
        let event = ui.activate(speakers).expect("a row is clicked");
        assert!(page.event(&mut ui, &event));
        assert!(matches!(
            received.try_recv(),
            Ok(AudioCommand::Default { sink: true, name }) if name == "speakers"
        ));

        // The server refused: the switch goes back and the note shows.
        publish(
            &page,
            AudioState {
                refused: 1,
                ..speakers_and_headset()
            },
        );
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(ui.is_active(mute));
        assert!(ui.is_visible(note));
        page.closed(&mut ui);
        assert!(!ui.is_visible(note));
    }

    /// A model that ended does nothing more: the switch goes back and the page says so.
    #[test]
    fn an_action_the_model_no_longer_takes_is_said_and_put_back() {
        let (mut page, received) = page();
        publish(&page, speakers_and_headset());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        let ids = page.ids.as_ref().expect("built");
        let (mute, note) = (ids.output.mute, ids.failure.note);
        assert!(ui.is_active(mute), "the headset is muted");
        drop(received);
        let event = ui.activate(mute).expect("the switch turns");
        assert!(page.event(&mut ui, &event));
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(ui.is_visible(note));
        assert!(ui.is_active(mute), "still muted");
    }

    #[test]
    fn a_note_shown_stays_in_the_page_built_again_until_its_surface_closes() {
        let note = |page: &Page, ui: &Ui| {
            page.ids
                .as_ref()
                .is_some_and(|ids| ui.is_visible(ids.failure.note))
        };
        let both = |refused| AudioState {
            refused,
            ..speakers_and_headset()
        };
        let headset = |refused| {
            let mut state = both(refused);
            state.outputs.remove(0);
            state
        };
        let build = |page: &mut Page| {
            let mut ui = Ui::new("Sound", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, None, &Look::plain());
            ui
        };
        let (mut page, _received) = page();
        publish(&page, both(0));
        let mut ui = build(&mut page);

        // A refusal that comes with a device that left: the page built again shows it.
        publish(&page, headset(1));
        assert_eq!(page.turn(&mut ui), Turn::Rebuild);
        let mut again = build(&mut page);
        assert!(
            note(&page, &again),
            "the refusal that came with the rebuild"
        );
        assert_eq!(
            again.announcement().map(|(text, _)| text.to_owned()),
            Some(tr("The action did not complete.")),
            "announced on the Ui the surface keeps"
        );

        // A device comes while the note is on screen: the page built again keeps it.
        publish(&page, both(1));
        assert_eq!(page.turn(&mut again), Turn::Rebuild);
        let third = build(&mut page);
        assert!(note(&page, &third));
        assert_eq!(
            third.announcement(),
            None,
            "a note already announced is not again"
        );

        // The popover closed: the next one starts without the note.
        page.discarded();
        let mut next = build(&mut page);
        assert!(!note(&page, &next));

        // A refusal in place, then a rebuild: the page built again keeps the note, silent.
        publish(&page, both(2));
        assert_eq!(page.turn(&mut next), Turn::Updated);
        assert!(note(&page, &next));
        publish(&page, headset(2));
        assert_eq!(page.turn(&mut next), Turn::Rebuild);
        let mut fourth = build(&mut page);
        assert!(note(&page, &fourth));
        assert_eq!(fourth.announcement(), None);

        // A refusal with a rebuild the popover closed before: nothing shown, nothing said.
        publish(&page, both(3));
        assert_eq!(page.turn(&mut fourth), Turn::Rebuild);
        page.discarded();
        let last = build(&mut page);
        assert!(!note(&page, &last));
        assert_eq!(last.announcement(), None);
    }

    /// The surface builds the page again on its own, as for a new height, before `turn` saw the
    /// refusal.
    #[test]
    fn a_refusal_just_before_the_surface_builds_the_page_again_is_said() {
        let (mut page, _received) = page();
        publish(&page, speakers_and_headset());
        let mut ui = Ui::new("Sound", Theme::default(), false);
        page.build(&mut ui, Ui::ROOT, None, &Look::plain());
        page.service.failed();
        let mut again = Ui::new("Sound", Theme::default(), false);
        page.build(&mut again, Ui::ROOT, None, &Look::plain());
        let note = page.ids.as_ref().map(|ids| ids.failure.note);
        assert_eq!(note.map(|id| again.is_visible(id)), Some(true));
        assert_eq!(
            again.announcement().map(|(text, _)| text.to_owned()),
            Some(tr("The action did not complete."))
        );
        assert_eq!(page.turn(&mut again), Turn::Unchanged, "said once");

        // A refusal with a device that left waits for the page the surface builds.
        let mut headset = speakers_and_headset();
        headset.outputs.remove(0);
        headset.refused = 1;
        publish(&page, headset);
        assert_eq!(page.turn(&mut again), Turn::Rebuild);
        assert!(page.changed(), "not shown yet");
        let mut third = Ui::new("Sound", Theme::default(), false);
        page.build(&mut third, Ui::ROOT, None, &Look::plain());
        assert!(third.announcement().is_some());
        assert_eq!(page.turn(&mut third), Turn::Unchanged);
    }

    #[test]
    fn a_page_closed_with_its_ui_kept_forgets_its_note_and_says_nothing() {
        let note = |page: &Page, ui: &Ui| {
            page.ids
                .as_ref()
                .is_some_and(|ids| ui.is_visible(ids.failure.note))
        };
        let fresh = |page: &mut Page| {
            let mut ui = Ui::new("Sound", Theme::default(), false);
            page.build(&mut ui, Ui::ROOT, None, &Look::plain());
            ui
        };
        let (mut page, _received) = page();
        let mut refused = 0;
        publish(&page, speakers_and_headset());
        let mut ui = fresh(&mut page);

        // A note shown in place, then the page closes: the page built again has none.
        refused += 1;
        publish(
            &page,
            AudioState {
                refused,
                ..speakers_and_headset()
            },
        );
        assert_eq!(page.turn(&mut ui), Turn::Updated);
        assert!(note(&page, &ui));
        page.closed(&mut ui);
        let mut next = fresh(&mut page);
        assert!(!note(&page, &next));

        // A refusal with a rebuild, then the page closes before it is built again.
        refused += 1;
        let mut headset = AudioState {
            refused,
            ..speakers_and_headset()
        };
        headset.outputs.remove(0);
        publish(&page, headset);
        assert_eq!(page.turn(&mut next), Turn::Rebuild);
        page.closed(&mut next);
        let mut later = fresh(&mut page);
        assert!(!note(&page, &later));
        assert_eq!(later.announcement(), None);

        // A refusal with a rebuild while the page is closed, as another surface's action
        // fails: the hidden page says nothing, and shows no note when it is built again.
        page.closed(&mut later);
        refused += 1;
        publish(
            &page,
            AudioState {
                refused,
                ..speakers_and_headset()
            },
        );
        assert_eq!(page.turn(&mut later), Turn::Rebuild);
        let last = fresh(&mut page);
        assert!(!note(&page, &last));
        assert_eq!(last.announcement(), None);
    }
}
