//! The greeter's screen on Sal (doc_shell.md, section 3; the plan of 2026-11-26, P3).
//!
//! Two layer surfaces on each output (`Placement`): the hearth, the prebuilt picture the
//! wallpaper draws (`athanor_wallpaper::HEARTH_DIR`), on the top layer, and over it, on the
//! overlay layer, the card on one output, with the keyboard exclusive, and the time and the
//! date on the others. The card follows the pointer (doc_lock_and_prompts.md, LP6 and D44).
//! The colours are Calmo's for
//! the variant ATHANOR_GREETER_VARIANT names and the high-contrast toggle (doc_shell.md, SH5);
//! the greeter reads no user setting. Every interactive widget carries an accessible name and
//! every string goes through gettext (SH13). Text from PAM, NSS and the seal is plain text,
//! made one line or several by `athanor_unit::text` before it is shown.
//!
//! The greetd conversation runs on a thread of its own and reaches the screen through
//! [`crate::bridge`]. The password is typed into Sal's trusted field, lent once into a
//! `Zeroizing<String>` when it is sent, and the field cleared ([`take_password`]). One that
//! nobody submits leaves the field the same way, `TYPED` after its last change.

use std::future::Future;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use athanor_sal::driver::{Anchor, KeyboardInteractivity, Layer, OutputInfo};
use athanor_sal::{
    Align, Application, Error, Event, FieldAidNames, IconTheme, Image, Key, KeyModifiers, Kind,
    LayerOptions, Priority, Rgba, Shell, SurfaceId, Symbolic, TextStyle, Theme, Ui, WidgetId, Wrap,
};
use athanor_style::appearance::Appearance;
use athanor_style::sal;
use athanor_style::variant::Variant;
use athanor_trust_state::{ReadError, State};
use athanor_unit::crash_loop::boottime;
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use crate::accounts::{typed_name_is_valid, Account};
use crate::auth::{greetd_socket, Outcome, Prompt};
use crate::bridge::{self, Screen, ToScreen};
use crate::i18n::{tr, tr_with};
use crate::model::{
    next_match, now_text, seal_retry, until_next_minute, Notices, Turn, CLOCK_FORMAT,
    SEAL_AGAIN_SECS,
};
use crate::power::{self, Failure, Power};

/// The icon theme the image ships for release 1.0 (doc_software.md; the plan of 2026-11-26,
/// section 1, item 6); the seal is ours, installed into hicolor, which every theme inherits.
pub const ICON_THEME: &str = "Adwaita";

/// Calmo's font, `[font] family` in athanor-style's `calmo/tokens.toml`.
const FONT_FAMILY: &str = "Inter";
/// Calmo's sizes (`[size]` in `calmo/tokens.toml`), in logical pixels.
const BODY: f32 = 13.0;
const CLOCK: f32 = 74.0;
const DATE: f32 = 14.0;
const TITLE: f32 = 16.0;
const SMALL: f32 = 11.5;
/// The avatar's initial, `.greeter-avatar` of the GTK screen.
const INITIAL: f32 = 24.0;
/// The card's least width with its padding, in logical pixels, `.greeter-card`'s of the GTK
/// screen.
const CARD_WIDTH: f32 = 320.0;
/// The size of the buttons' icons and of the seal, in logical pixels.
const ICON: u16 = 16;
const SEAL_ICON: u16 = 24;
/// The longest line kept of a text PAM, NSS or the seal gives.
const TEXT_CHARS: usize = 1024;
/// How long greetd may keep the turn before the card says so. A wrong password takes PAM about
/// 3 s.
const SLOW_AFTER: Duration = Duration::from_secs(15);
/// How many seconds a text that nobody submits stays in a password field after the last key that
/// changed it, as at the lock (doc_lock_and_prompts.md, LP8).
const TYPED: i64 = 120;

/// The variant ATHANOR_GREETER_VARIANT names; light otherwise.
fn initial_variant() -> Variant {
    std::env::var("ATHANOR_GREETER_VARIANT")
        .ok()
        .and_then(|name| Variant::from_name(&name))
        .unwrap_or(Variant::Light)
}

/// Calmo's colours for `variant`, the factory accent or high contrast's own: no user setting.
fn palette(variant: Variant) -> sal::Palette {
    sal::palette(&Appearance {
        dark: variant.is_dark(),
        high_contrast: variant.is_high_contrast(),
        ..Appearance::default()
    })
}

/// The screen's colours and measures for `variant`: the card on Calmo's `surf`, its fields on
/// `surf2`, over a transparent surface that shows the hearth.
fn theme(variant: Variant) -> Theme {
    let p = palette(variant);
    let mut theme = Theme::default();
    theme.background = Rgba([0, 0, 0, 0]);
    theme.surface = Rgba(p.surf2);
    theme.view = Rgba(p.surf2);
    theme.text = Rgba(p.ink);
    theme.accent = Rgba(p.acc);
    theme.on_accent = Rgba(p.acc_ink);
    theme.border = Rgba(p.line);
    theme.focus = Rgba(p.acc_fg);
    theme.warning = Rgba(p.bad);
    theme.island = Rgba(p.surf);
    theme.island_radius = sal::radius::CARD;
    theme.island_padding = 22.0;
    theme.font_family = Some(FONT_FAMILY.into());
    theme.font_size = BODY;
    theme.margin = 16.0;
    theme
}

/// The colours a symbolic icon is drawn in on `variant`.
fn symbolic(variant: Variant) -> Symbolic {
    let p = palette(variant);
    Symbolic {
        ink: Rgba(p.ink),
        success: Rgba(p.ok),
        warning: Rgba(p.warn),
        error: Rgba(p.bad),
    }
}

/// A text of `size` logical pixels at `weight`.
fn style(size: f32, weight: u16) -> TextStyle {
    TextStyle {
        scale: size / BODY,
        weight,
        ..TextStyle::default()
    }
}

/// The hearth for `variant`: the prebuilt picture, or none in high contrast, which has no
/// hearth, only a flat fill (calmo's `generate.py`, `greeter_background`).
fn hearth_image(variant: Variant) -> Option<Result<Image, Error>> {
    if variant.is_high_contrast() {
        return None;
    }
    let scheme = if variant.is_dark() {
        athanor_wallpaper::ColorScheme::Dark
    } else {
        athanor_wallpaper::ColorScheme::Light
    };
    Some(decode_png(&athanor_wallpaper::hearth_path(scheme)))
}

/// A PNG the image ships under /usr: decoded at its own size, which Sal scales to the output.
fn decode_png(path: &std::path::Path) -> Result<Image, Error> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let size = reader
        .output_buffer_size()
        .ok_or("the picture is too large")?;
    let mut pixels = vec![0; size];
    let info = reader.next_frame(&mut pixels)?;
    pixels.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => pixels,
        png::ColorType::Rgb => pixels
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
        other => return Err(format!("{}: a {other:?} picture", path.display()).into()),
    };
    Image::from_rgba8(info.width, info.height, rgba)
}

/// The hearth's surface: the picture over the whole output, or Calmo's `bg1`.
fn hearth_ui(variant: Variant, picture: Option<&Image>) -> Ui {
    let mut theme = theme(variant);
    theme.background = Rgba(palette(variant).bg1);
    // Edge to edge: the picture covers the whole output.
    theme.margin = 0.0;
    let mut ui = Ui::new("", theme, crate::i18n::is_rtl());
    if let Some(image) = picture {
        ui.picture(Ui::ROOT, image.clone(), "");
    }
    ui
}

/// The surface over the hearth: the keyboard is the one's with the `card`.
fn card_options(card: bool) -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = "greeter".into();
    options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
    if card {
        options.keyboard = KeyboardInteractivity::Exclusive;
    }
    options
}

fn hearth_options() -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Top);
    options.namespace = "greeter-background".into();
    options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
    options.exclusive_zone = -1;
    options
}

/// An output's size in logical pixels, and the scale its icons are drawn at.
type Area = ((f32, f32), u16);

/// The area of `output`.
fn measure(output: &OutputInfo) -> Area {
    let scale = u16::try_from(output.scale_factor.max(1)).unwrap_or(1);
    if let Some((w, h)) = output.logical_size {
        return ((w as f32, h as f32), scale);
    }
    let mode = output.modes.iter().find(|mode| mode.current);
    let (w, h) = mode.map_or((1280, 800), |mode| mode.dimensions);
    let scale_f = f32::from(scale);
    ((w as f32 / scale_f, h as f32 / scale_f), scale)
}

/// The password typed in `field`, lent once into memory that is erased when dropped, and the
/// field cleared: the only copy the greeter makes (the plan of 2026-11-26, section 3.4).
pub fn take_password(ui: &mut Ui, field: WidgetId) -> Zeroizing<String> {
    let secret = Zeroizing::new(ui.password_text(field).unwrap_or_default().to_owned());
    ui.set_field_text(field, "");
    secret
}

/// What the card's field asks for.
#[derive(Clone, PartialEq)]
enum Ask {
    /// The password of the card's account, before the sign-in: "Password for {name}".
    Password(String),
    /// "Other user"'s name, sent to greetd as typed.
    UserName,
    /// A question of PAM's, in its words: hidden as it is typed when `true`, or shown.
    Question(String, bool),
}

/// The time of the text in a password field; its timer ends with it.
struct Kept {
    /// When the text leaves the field, in seconds on the greeter's `clock`.
    until: i64,
    timer: JoinHandle<()>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.timer.abort();
    }
}

/// The widgets of the card's field row, built again at each question: a field's name is set
/// when it is added.
struct FieldRow {
    back: WidgetId,
    field: WidgetId,
    /// Whether `field` is a password field, whose text [`take_password`] reads.
    secret: bool,
    /// None while a password field is empty, and for a field that shows its text.
    kept: Option<Kept>,
    submit: WidgetId,
    cancel: WidgetId,
}

/// The widgets the screen changes after it is built.
struct Widgets {
    seal_image: WidgetId,
    seal_words: WidgetId,
    clock: WidgetId,
    date: WidgetId,
    list_page: WidgetId,
    list: Option<WidgetId>,
    rows: Vec<WidgetId>,
    /// The failure on the list's page, where a power request can fail too.
    list_error: WidgetId,
    list_error_text: WidgetId,
    /// The card, around the list's page and the entry's.
    island: WidgetId,
    card_page: WidgetId,
    initial: WidgetId,
    name: WidgetId,
    user_line: WidgetId,
    pam_info: WidgetId,
    pam_error: WidgetId,
    pam_error_text: WidgetId,
    question: WidgetId,
    row: WidgetId,
    fields: FieldRow,
    status: WidgetId,
    error: WidgetId,
    error_text: WidgetId,
    layout: WidgetId,
    contrast: WidgetId,
    suspend: WidgetId,
    restart: WidgetId,
    shutdown: WidgetId,
    /// The labels whose ink the variant sets, painted again when it changes: Calmo's `ink2`,
    /// `bad`, `acc_fg` and `clock_ink`.
    inks: [Vec<WidgetId>; 4],
}

/// What the greeter shows on one output.
#[derive(Debug)]
struct Place<S> {
    output: u32,
    area: Area,
    /// The surface over the hearth: the card's, or the time and the date alone. None until it
    /// opens, and once the compositor closed it.
    face: Option<S>,
    hearth: Option<S>,
    /// The time and the date, where the card is not.
    clock: Option<(WidgetId, WidgetId)>,
}

/// The outputs, and which one has the card. Generic over the surface, so that its tests need no
/// compositor.
#[derive(Debug)]
struct Placement<S> {
    places: Vec<Place<S>>,
    /// The output with the card, None while no output can show it: the next one announced takes
    /// it. Without this, a card whose output left would leave no sign-in anywhere.
    card: Option<u32>,
    /// The output whose face the pointer is on.
    under_pointer: Option<u32>,
}

impl<S: Copy + Eq> Placement<S> {
    const fn new() -> Self {
        Placement {
            places: Vec::new(),
            card: None,
            under_pointer: None,
        }
    }

    /// `output` announced: whether it takes the card, which no other output has.
    fn announced(&mut self, output: u32, area: Area) -> bool {
        self.places.retain(|place| place.output != output);
        self.places.push(Place {
            output,
            area,
            face: None,
            hearth: None,
            clock: None,
        });
        *self.card.get_or_insert(output) == output
    }

    fn at(&mut self, output: u32) -> Option<&mut Place<S>> {
        self.places.iter_mut().find(|place| place.output == output)
    }

    /// The output whose face is `surface`.
    fn output_of(&self, surface: S) -> Option<u32> {
        let place = self.places.iter().find(|place| place.face == Some(surface));
        place.map(|place| place.output)
    }

    /// The card's surface.
    fn card(&self) -> Option<S> {
        let place = self
            .places
            .iter()
            .find(|place| Some(place.output) == self.card)?;
        place.face
    }

    /// The pointer entered (`inside`) or left `surface`: the output without the card it is on
    /// now. A popup of the card is no face, and changes nothing.
    fn pointer(&mut self, surface: S, inside: bool) -> Option<u32> {
        let output = self.output_of(surface)?;
        if !inside {
            self.under_pointer = self.under_pointer.filter(|&under| under != output);
            return None;
        }
        self.under_pointer = Some(output);
        (self.card != Some(output)).then_some(output)
    }

    /// `surface` closed without the greeter asking: the output the card it had goes to, if any.
    /// A compositor closes a layer before it withdraws the output or after, or refuses it on an
    /// output that stays: in each case the output shows it no more, and Sal asks for no other
    /// there until it leaves.
    fn closed(&mut self, surface: S) -> Option<u32> {
        if let Some(place) = self.places.iter_mut().find(|p| p.hearth == Some(surface)) {
            place.hearth = None;
        }
        let output = self.output_of(surface)?;
        self.at(output)?.face = None;
        self.rehome(output)
    }

    /// `output` left: its hearth, if it is still open, and the output its card goes to, if any.
    fn left(&mut self, output: u32) -> (Option<S>, Option<u32>) {
        let hearth = self.at(output).and_then(|place| place.hearth);
        self.places.retain(|place| place.output != output);
        (hearth, self.rehome(output))
    }

    /// The card, when `gone` had it, to the output the pointer is on, or else to the first one
    /// that shows a face; to none, it waits for the next output announced.
    fn rehome(&mut self, gone: u32) -> Option<u32> {
        self.under_pointer = self.under_pointer.filter(|&under| under != gone);
        if self.card != Some(gone) {
            return None;
        }
        let first = self.places.iter().find(|place| place.face.is_some());
        self.card = self.under_pointer.or(first.map(|place| place.output));
        self.card
    }
}

/// The greeter: its surfaces, the sign-in under way and what the card shows.
pub struct Greeter {
    accounts: Vec<Account>,
    /// The names type-ahead reads: each account's, then "Other user".
    names: Vec<String>,
    variant: Variant,
    icons: IconTheme,
    runtime: Handle,
    /// greetd's socket.
    greetd: PathBuf,
    screen: Screen,
    messages: Receiver<ToScreen>,
    /// The hearth decoded, for the light and the dark variant.
    hearths: [Option<Image>; 2],
    placed: Placement<SurfaceId>,
    size: (f32, f32),
    scale: u16,
    widgets: Option<Widgets>,
    /// What the run cannot go on without, which ends it at the turn.
    failure: Option<Error>,
    /// The account whose card is open, None for "Other user"; the list shows when `on_list`.
    selected: Option<usize>,
    on_list: bool,
    ask: Ask,
    waiting: bool,
    /// How many times greetd got the turn, and whether it has kept this one for `slow_after`.
    step: u64,
    slow: bool,
    slow_after: Duration,
    /// Seconds on a clock that counts a sleep too, [`boottime`]; the tests move it.
    clock: fn() -> std::io::Result<i64>,
    turn: Turn,
    notices: Notices,
    /// Where the answer to PAM's open question goes, while one is open.
    pending: Option<oneshot::Sender<Zeroizing<String>>>,
    status: Option<String>,
    error: Option<String>,
    /// `error` says that the previous sign-in has not ended yet, which stops being true.
    refused: bool,
    seal: Result<State, ReadError>,
}

impl Greeter {
    /// A greeter for `accounts`, whose conversations and timers run on
    /// `runtime` and reach the screen through `screen` and `messages`. The default card is the
    /// first: the first key pressed is the first character of its password. Without a list,
    /// "Other user"'s.
    pub fn new(
        accounts: Vec<Account>,
        runtime: Handle,
        screen: Screen,
        messages: Receiver<ToScreen>,
    ) -> Self {
        let names = accounts
            .iter()
            .map(|account| account.full_name.clone())
            .chain([tr("Other user")])
            .collect();
        let ask = match accounts.first() {
            Some(account) => Ask::Password(password_name(account)),
            None => Ask::UserName,
        };
        let selected = (!accounts.is_empty()).then_some(0);
        Greeter {
            accounts,
            names,
            variant: initial_variant(),
            icons: IconTheme::system(ICON_THEME),
            runtime,
            greetd: greetd_socket(),
            screen,
            messages,
            hearths: [None, None],
            placed: Placement::new(),
            size: (1280.0, 800.0),
            scale: 1,
            widgets: None,
            failure: None,
            selected,
            on_list: false,
            ask,
            waiting: false,
            step: 0,
            slow: false,
            slow_after: SLOW_AFTER,
            clock: boottime,
            turn: Turn::default(),
            notices: Notices::default(),
            pending: None,
            status: None,
            error: None,
            refused: false,
            // Until the service answers, nothing backs the badge.
            seal: Err(ReadError::Io(std::io::ErrorKind::NotConnected)),
        }
    }

    /// The surface of an output without the card, `size` large: the time and the date over the
    /// hearth, where the card shows them.
    fn plain(&self, size: (f32, f32)) -> Result<(Ui, (WidgetId, WidgetId)), Error> {
        let mut ui = Ui::new("Athanor", theme(self.variant), crate::i18n::is_rtl());
        (ui.min_width, ui.min_height) = size;
        // The room of the card's top line, whose tallest widget is the seal: the time stays in
        // its place when the card comes and goes.
        let room = Image::from_rgba8(1, 1, vec![0; 4])?;
        ui.image(Ui::ROOT, room, f32::from(SEAL_ICON), "");
        let clock = clock_labels(&mut ui);
        ui.set_ink(clock.0, Some(Rgba(palette(self.variant).clock_ink)));
        show_time(&mut ui, clock);
        ui.layout();
        Ok((ui, clock))
    }

    /// Whether the card stays where it is, wherever the pointer goes (LP6): its field holds text,
    /// which is never copied to another surface, a sign-in is under way, or PAM waits for an
    /// answer.
    fn holds_card(&self, ui: &Ui) -> bool {
        let typed = self.widgets.as_ref().is_some_and(|w| {
            let field = w.fields.field;
            if w.fields.secret {
                ui.password_text(field).is_some_and(|text| !text.is_empty())
            } else {
                ui.field_text(field).is_some_and(|text| !text.is_empty())
            }
        });
        typed || self.waiting || self.pending.is_some()
    }

    /// Asks the seal's state at start, hourly, and sooner after no answer (doc_shell.md, SH12),
    /// and wakes the clock when its minute changes, both on the worker.
    pub fn start_timers(&self) {
        let screen = self.screen.clone();
        self.runtime.spawn(async move {
            let mut missed = 0_usize;
            loop {
                let read = crate::seal::ask().await;
                let delay = match seal_retry(&read, missed) {
                    Some(delay) => {
                        missed = missed.saturating_add(1);
                        delay
                    }
                    None => {
                        missed = 0;
                        SEAL_AGAIN_SECS
                    }
                };
                if !screen.send(ToScreen::Seal(Box::new(read))) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(u64::from(delay))).await;
            }
        });
        let screen = self.screen.clone();
        self.runtime.spawn(async move {
            loop {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs());
                tokio::time::sleep(Duration::from_secs(until_next_minute(now))).await;
                if !screen.send(ToScreen::Tick) {
                    break;
                }
            }
        });
    }

    /// The symbolic icon `name` at `size`; a missing one is a transparent pixel, logged, so that
    /// its control keeps its name and its place.
    fn icon(&self, name: &str, size: u16) -> Result<Image, Error> {
        self.icons
            .symbolic(name, size, self.scale, &symbolic(self.variant))
            .or_else(|error| {
                tracing::warn!(icon = name, %error, "an icon of the greeter is missing");
                Image::from_rgba8(1, 1, vec![0; 4])
            })
    }

    /// The card on a surface `self.size` large: every widget, then what the card shows.
    fn build(&mut self) -> Result<Ui, Error> {
        let rtl = crate::i18n::is_rtl();
        let mut ui = Ui::new("Athanor", theme(self.variant), rtl);
        (ui.min_width, ui.min_height) = self.size;
        // The trusted field's aids name themselves in the greeter's language, as the lock's do.
        ui.set_field_aid_names(FieldAidNames {
            show: tr("Show Text"),
            hide: tr("Hide Text"),
            caps_lock: tr("Caps Lock is on"),
            show_item: tr("Show Text"),
        });
        let mut inks: [Vec<WidgetId>; 4] = Default::default();
        let [secondary, bad, accent, clock_ink] = &mut inks;

        // Top: the wordmark at the start, the seal at the end.
        let top = ui.add(Ui::ROOT, Kind::CenterBox);
        let wordmark = ui.add(top, Kind::Label("Athanor".into()));
        ui.set_text_style(wordmark, style(DATE, 600));
        ui.inline(top, [0.0, 0.0]);
        let seal = ui.inline(top, [0.0, 0.0]);
        let badge = self.icon("athanor-seal-attention-symbolic", SEAL_ICON)?;
        let seal_image = ui.image(seal, badge, f32::from(SEAL_ICON), "");
        let seal_words = ui.add(seal, Kind::Label(String::new()));
        ui.set_text_style(seal_words, style(SMALL, 600));

        // The clock and the date, over the card.
        let (clock, date) = clock_labels(&mut ui);
        clock_ink.push(clock);

        // The card, centred in what the clock and the footer leave: an island takes the rest of
        // its column and centres its children along it. `fit_card` sets its margins.
        let island = ui.island(Ui::ROOT, true, [0.0; 4]);

        // The list (doc_lock_and_prompts.md, LP19): one row per account, then "Other user".
        // Never built when it is hidden, so that no account name reaches the accessibility
        // tree. A row reads "full name" or, beside an account of the same name, "full name,
        // user name". ponytail: no scroll; a list taller than the output overflows it, which
        // a scroll view of the GTK list's 360 px fixes when a machine lists that many.
        let list_page = ui.add(island, Kind::Column);
        let (list, rows) = if self.accounts.is_empty() {
            (None, Vec::new())
        } else {
            let list = ui.list(list_page, &tr("Accounts"));
            let mut rows: Vec<WidgetId> = self
                .accounts
                .iter()
                .map(|account| {
                    let text = if account.shows_user {
                        account.accessible_name()
                    } else {
                        account.full_name.clone()
                    };
                    let row = ui.list_row(list, &athanor_unit::text::line(&text, TEXT_CHARS));
                    // Read "full name, user name" whatever the row shows (LP19, item 24).
                    let name = athanor_unit::text::line(&account.accessible_name(), TEXT_CHARS);
                    ui.set_accessible_name(row, Some(&name));
                    row
                })
                .collect();
            rows.push(ui.list_row(list, &tr("Other user")));
            (Some(list), rows)
        };
        let list_error = ui.alert(list_page, "");
        let list_error_text = small(&mut ui, list_error, 600);
        bad.push(list_error_text);

        // The card of the entry selected: its initial, its name, PAM's lines and the field.
        // No picture: the greeter decodes no image an account supplied and reads no file under
        // a home directory (doc_lock_and_prompts.md, LP19).
        let card_page = ui.add(island, Kind::Column);
        let initial = centred(&mut ui, card_page, Kind::Label(String::new()));
        ui.set_text_style(initial, style(INITIAL, 600));
        accent.push(initial);
        let name = centred(&mut ui, card_page, Kind::Label(String::new()));
        ui.set_text_style(name, style(TITLE, 600));
        // The user name, under a full name that another listed account shares.
        let user_line = centred(&mut ui, card_page, Kind::Label(String::new()));
        ui.set_text_style(user_line, style(SMALL, 500));
        secondary.push(user_line);
        let pam_info = small(&mut ui, card_page, 500);
        secondary.push(pam_info);
        let pam_error = ui.alert(card_page, "");
        let pam_error_text = small(&mut ui, pam_error, 600);
        bad.push(pam_error_text);
        // PAM's question after the password (a new password, a one-time code), in its words.
        let question = small(&mut ui, card_page, 500);
        secondary.push(question);
        let row = ui.inline(card_page, [0.0, 0.0]);
        ui.set_fill(row, true);
        let fields = self.field_row(&mut ui, row)?;
        let status = small(&mut ui, card_page, 500);
        secondary.push(status);
        // A failed sign-in is announced, not only painted.
        let error = ui.alert(card_page, "");
        let error_text = small(&mut ui, error, 600);
        bad.push(error_text);

        // Bottom, at the end: keyboard layout, accessibility, power.
        let footer = ui.inline(Ui::ROOT, [0.0, 0.0]);
        ui.set_align(footer, [Align::End, Align::End]);
        let layout = ui.add(footer, Kind::Label(String::new()));
        ui.set_text_style(layout, style(SMALL, 600));
        ui.set_visible(layout, false);
        let high_contrast = tr("High contrast");
        let contrast_icon = self.icon("preferences-desktop-accessibility-symbolic", ICON)?;
        let contrast = ui.icon_toggle(
            footer,
            &high_contrast,
            contrast_icon,
            f32::from(ICON),
            self.variant.is_high_contrast(),
        );
        ui.set_tooltip(contrast, Some(&high_contrast));
        let mut power = |icon: &str, label: &str| -> Result<WidgetId, Error> {
            let image = self.icon(icon, ICON)?;
            let button = ui.icon_button(footer, label, image, f32::from(ICON), None);
            ui.set_tooltip(button, Some(label));
            Ok(button)
        };
        // Adwaita 51 has no system-suspend-symbolic; its moon stands for sleep, as before the port.
        let suspend = power("weather-clear-night-symbolic", &tr("Suspend"))?;
        let restart = power("system-reboot-symbolic", &tr("Restart"))?;
        let shutdown = power("system-shutdown-symbolic", &tr("Shut down"))?;

        let focus = match rows.get(self.selected.unwrap_or(self.accounts.len())) {
            Some(&row) if self.on_list => Some(row),
            _ => Some(fields.field),
        };
        self.widgets = Some(Widgets {
            seal_image,
            seal_words,
            clock,
            date,
            list_page,
            list,
            rows,
            list_error,
            list_error_text,
            island,
            card_page,
            initial,
            name,
            user_line,
            pam_info,
            pam_error,
            pam_error_text,
            question,
            row,
            fields,
            status,
            error,
            error_text,
            layout,
            contrast,
            suspend,
            restart,
            shutdown,
            inks,
        });
        self.paint(&mut ui);
        self.show_clock(&mut ui);
        self.show_seal(&mut ui)?;
        self.show_card(&mut ui);
        ui.set_focus(focus);
        ui.layout();
        Ok(ui)
    }

    /// Lays the card out for what it shows now. It is centred by its island's side margins,
    /// which leave it `CARD_WIDTH`; where its widgets measure wider, as with the "Cancel" of a
    /// question of PAM's, the surface would grow past the output, so the margins give up what
    /// overflows.
    fn fit_card(&self, ui: &mut Ui) {
        let Some(w) = &self.widgets else {
            return;
        };
        let inner = self.size.0 - 2.0 * ui.theme.margin;
        let side = (inner - CARD_WIDTH) / 2.0 - ui.theme.island_padding;
        let margin = |side: f32| [24.0, side.max(0.0), 24.0, side.max(0.0)];
        ui.set_island_margin(w.island, margin(side));
        let over = ui.layout().0 - self.size.0;
        if over > 0.0 {
            ui.set_island_margin(w.island, margin(side - over / 2.0));
            ui.layout();
        }
    }

    /// The field row under `row` for what the card asks now: back, the field, sign in, and
    /// cancel, shown only while PAM's question is open.
    fn field_row(&self, ui: &mut Ui, row: WidgetId) -> Result<FieldRow, Error> {
        let back_label = tr("Back to the list");
        let image = self.icon("go-previous-symbolic", ICON)?;
        let back = ui.icon_button(row, &back_label, image, f32::from(ICON), None);
        ui.set_tooltip(back, Some(&back_label));
        let (field, secret) = match &self.ask {
            Ask::Password(name) | Ask::Question(name, true) => {
                (ui.trusted_password(row, name), true)
            }
            Ask::UserName => (ui.field(row, &tr("User name"), ""), false),
            Ask::Question(text, false) => (ui.field(row, text, ""), false),
        };
        // The GTK greeter's placeholders, in its catalog. The trusted field's aids keep GTK's
        // own names (Sal's default), as the GTK greeter, which loads no GTK catalog, said them.
        match &self.ask {
            Ask::Password(_) => ui.set_placeholder(field, &tr("Password")),
            Ask::UserName => ui.set_placeholder(field, &tr("User name")),
            Ask::Question(..) => {}
        }
        ui.set_fill(field, true);
        let image = self.icon("go-next-symbolic", ICON)?;
        let submit = ui.icon_button(row, &tr("Sign in"), image, f32::from(ICON), None);
        // Ends an open question of PAM's, and with it the sign-in.
        let cancel = ui.add(row, Kind::Button(tr("Cancel")));
        Ok(FieldRow {
            back,
            field,
            secret,
            kept: None,
            submit,
            cancel,
        })
    }

    /// Paints the inks the variant sets by hand.
    fn paint(&self, ui: &mut Ui) {
        let Some(w) = &self.widgets else {
            return;
        };
        let p = palette(self.variant);
        for (ids, ink) in w.inks.iter().zip([p.ink2, p.bad, p.acc_fg, p.clock_ink]) {
            for &id in ids {
                ui.set_ink(id, Some(Rgba(ink)));
            }
        }
    }

    fn show_clock(&self, ui: &mut Ui) {
        if let Some(w) = &self.widgets {
            show_time(ui, (w.clock, w.date));
        }
    }

    /// The seal of SH12 (package 1d): the badge the trust state backs, its header as words and
    /// accessible name, the reason as tooltip.
    fn show_seal(&self, ui: &mut Ui) -> Result<(), Error> {
        let Some(w) = &self.widgets else {
            return Ok(());
        };
        let now = crate::seal::now();
        let badge = crate::seal::badge(&self.seal, now);
        let header = crate::seal::header(badge);
        ui.set_image(
            w.seal_image,
            Some(self.icon(crate::seal::icon(badge), SEAL_ICON)?),
        );
        ui.set_text(w.seal_image, &header);
        ui.set_text(w.seal_words, &header);
        let detail = athanor_unit::text::lines(&crate::seal::detail(&self.seal, now), TEXT_CHARS);
        ui.set_tooltip(w.seal_words, Some(&detail));
        Ok(())
    }

    /// The page and the card as the state has them.
    fn show_card(&self, ui: &mut Ui) {
        let Some(w) = &self.widgets else {
            return;
        };
        ui.set_visible(w.list_page, self.on_list);
        ui.set_visible(w.card_page, !self.on_list);
        let account = self.selected.and_then(|index| self.accounts.get(index));
        let (initial, name) = match account {
            Some(account) => (account.initial(), account.full_name.clone()),
            None => (String::new(), tr("Other user")),
        };
        ui.set_text(w.initial, &athanor_unit::text::line(&initial, TEXT_CHARS));
        ui.set_visible(w.initial, account.is_some());
        ui.set_text(w.name, &athanor_unit::text::line(&name, TEXT_CHARS));
        let user = account.map(|a| a.user.as_str()).unwrap_or_default();
        ui.set_text(w.user_line, &athanor_unit::text::line(user, TEXT_CHARS));
        ui.set_visible(w.user_line, account.is_some_and(|a| a.shows_user));
        let question = match &self.ask {
            Ask::Question(text, _) => Some(text.as_str()),
            _ => None,
        };
        ui.set_text(w.question, question.unwrap_or_default());
        ui.set_visible(w.question, question.is_some());
        let f = &w.fields;
        ui.set_visible(f.back, w.list.is_some());

        ui.set_sensitive(f.field, !self.waiting);
        ui.set_sensitive(f.submit, !self.waiting);
        self.show_notices(ui);
        self.show_lines(ui);
    }

    /// PAM's PAM_TEXT_INFO and PAM_ERROR_MSG lines, and cancel while its question is open.
    fn show_notices(&self, ui: &mut Ui) {
        let Some(w) = &self.widgets else {
            return;
        };
        let info = athanor_unit::text::lines(&self.notices.info.join("\n"), TEXT_CHARS);
        ui.set_text(w.pam_info, &info);
        ui.set_visible(w.pam_info, !info.is_empty());
        let error = athanor_unit::text::lines(&self.notices.error.join("\n"), TEXT_CHARS);
        ui.set_text(w.pam_error, &error);
        ui.set_text(w.pam_error_text, &error);
        ui.set_visible(w.pam_error, !error.is_empty());
        ui.set_visible(w.fields.cancel, self.notices.cancellable);
        self.fit_card(ui);
    }

    /// The greeter's own lines: its progress, or that greetd is slow, and the failure of a
    /// sign-in or of a power request, on the page that shows.
    fn show_lines(&self, ui: &mut Ui) {
        let Some(w) = &self.widgets else {
            return;
        };
        let slow = self.slow.then(slow_text);
        let status = slow.as_ref().or(self.status.as_ref());
        ui.set_text(w.status, status.map(String::as_str).unwrap_or_default());
        ui.set_visible(w.status, status.is_some());
        let error = self.error.as_deref().unwrap_or_default();
        for (alert, text) in [(w.error, w.error_text), (w.list_error, w.list_error_text)] {
            ui.set_text(alert, error);
            ui.set_text(text, error);
            ui.set_visible(alert, self.error.is_some());
        }
        self.fit_card(ui);
    }

    /// The keyboard layout, read from the seat; hidden when the seat names none: the chip never
    /// shows a constant. Its text is its accessible name, "Keyboard layout: {layout}".
    fn layout_chip(&self, ui: &mut Ui, layout: Option<(u32, String)>) {
        let Some(w) = &self.widgets else {
            return;
        };
        match layout {
            Some((_, name)) => {
                let name = athanor_unit::text::line(&name, TEXT_CHARS);
                ui.set_text(
                    w.layout,
                    &tr_with("Keyboard layout: {layout}", "layout", &name),
                );
                ui.set_visible(w.layout, true);
            }
            None => ui.set_visible(w.layout, false),
        }
        ui.layout();
    }

    /// The field row again, for what the card asks now, with the focus in its field.
    fn rebuild_fields(&mut self, ui: &mut Ui) {
        let Some(row) = self.widgets.as_ref().map(|w| w.row) else {
            return;
        };
        ui.remove_children(row);
        let fields = match self.field_row(ui, row) {
            Ok(fields) => fields,
            Err(error) => {
                self.failure.get_or_insert(error);
                return;
            }
        };
        let field = fields.field;
        if let Some(w) = self.widgets.as_mut() {
            w.fields = fields;
        }
        self.show_card(ui);
        ui.set_focus(Some(field));
        ui.layout();
    }

    /// Opens the card of `index`, or "Other user"'s for None, with its field ready.
    fn open(&mut self, ui: &mut Ui, index: Option<usize>) {
        let account = index.and_then(|index| self.accounts.get(index));
        self.selected = account.and(index);
        self.on_list = false;
        self.notices.start();
        self.status = None;
        self.error = None;
        self.reset(ui);
    }

    /// The card as it was before the sign-in: the password field, ready, or on "Other user"'s
    /// card the name field, empty, so that a password typed there by mistake stays neither on
    /// screen nor in the accessibility tree.
    fn reset(&mut self, ui: &mut Ui) {
        self.pending = None;
        self.waiting = false;
        self.slow = false;
        self.notices.close_question();
        self.ask = match self.selected.and_then(|index| self.accounts.get(index)) {
            Some(account) => Ask::Password(password_name(account)),
            None => Ask::UserName,
        };
        self.rebuild_fields(ui);
    }

    /// Nothing can be typed while greetd has the turn.
    fn wait(&mut self, ui: &mut Ui) {
        self.greetd_has_the_turn();
        self.notices.close_question();
        self.show_card(ui);
    }

    /// greetd works on a step of the sign-in: the card says so when it takes `slow_after`. It is
    /// never cut (doc_lock_and_prompts.md, LP19).
    fn greetd_has_the_turn(&mut self) {
        self.waiting = true;
        self.slow = false;
        self.step = self.step.wrapping_add(1);
        let (step, after, screen) = (self.step, self.slow_after, self.screen.clone());
        self.runtime.spawn(async move {
            tokio::time::sleep(after).await;
            screen.send(ToScreen::Slow(step));
        });
    }

    /// The text of the card's field, which is left empty and with no time running: the only way
    /// a text is sent or dropped. A field built again starts the same way.
    fn take_text(&mut self, ui: &mut Ui) -> Zeroizing<String> {
        let Some(f) = self.widgets.as_mut().map(|w| &mut w.fields) else {
            return Zeroizing::default();
        };
        f.kept = None;
        if f.secret {
            return take_password(ui, f.field);
        }
        let text = Zeroizing::new(ui.field_text(f.field).unwrap_or_default());
        ui.set_field_text(f.field, "");
        text
    }

    /// Takes from the password field a text whose time is over, before a key of the card or its
    /// button acts on it (doc_lock_and_prompts.md, LP8); a clock that cannot be read keeps no
    /// text. The field's own "Show Text" is Sal's and does not come here: it shows the text until
    /// the timer's next second. The focus, the lines on the card and PAM's open question stay as
    /// they are, and nothing is announced.
    fn expire(&mut self, ui: &mut Ui) {
        let kept = self.widgets.as_ref().and_then(|w| w.fields.kept.as_ref());
        if kept.is_some_and(|kept| (self.clock)().map_or(true, |now| kept.until <= now)) {
            drop(self.take_text(ui));
            ui.layout();
        }
    }

    /// The field's text changed: a password's time starts again, and an empty field has none.
    /// The greeter's own lines go; PAM's stay until the next sign-in starts.
    fn edited(&mut self, ui: &mut Ui) {
        self.expire(ui);
        if let Some(f) = self.widgets.as_mut().map(|w| &mut w.fields) {
            // `password_text` is None for a field that shows its text.
            let holds = ui.password_text(f.field).is_some_and(|t| !t.is_empty());
            let (clock, screen) = (self.clock, self.screen.clone());
            f.kept = holds.then(|| {
                let until = clock().map_or(i64::MIN, |now| now.saturating_add(TYPED));
                // A timer of tokio's stops while the computer sleeps, `clock` does not: it is
                // read each second.
                let timer = self.runtime.spawn(async move {
                    while clock().is_ok_and(|now| now < until) {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    screen.send(ToScreen::Typed);
                });
                Kept { until, timer }
            });
        }
        if self.status.is_some() || self.error.is_some() {
            self.status = None;
            self.error = None;
            self.show_lines(ui);
        }
    }

    /// A question of PAM's, put on the card in its words; its answer goes to `reply`.
    fn ask(&mut self, ui: &mut Ui, prompt: Prompt, reply: oneshot::Sender<Zeroizing<String>>) {
        let (text, secret) = match prompt {
            Prompt::Secret(text) => (text, true),
            Prompt::Visible(text) => (text, false),
        };
        self.pending = Some(reply);
        self.status = None;
        self.waiting = false;
        self.slow = false;
        self.notices.ask();
        self.ask = Ask::Question(athanor_unit::text::lines(&text, TEXT_CHARS), secret);
        self.rebuild_fields(ui);
    }

    /// Signs in, or answers the question PAM has open.
    fn sign_in(&mut self, ui: &mut Ui) {
        self.expire(ui);
        let Some(w) = &self.widgets else {
            return;
        };
        let (field, secret) = (w.fields.field, w.fields.secret);
        if self.waiting {
            return;
        }
        // PAM would count an empty password as a wrong one, towards the lockout: nothing is sent,
        // and a question stays open.
        if secret && ui.password_text(field).is_none_or(str::is_empty) {
            return;
        }
        let mut typed = self.take_text(ui);
        // A question of PAM's is open: this is its answer, not a new sign-in.
        if let Some(reply) = self.pending.take() {
            self.wait(ui);
            if reply.send(typed).is_err() {
                tracing::warn!("the sign-in ended before its question was answered");
            }
            return;
        }
        // "Other user" has typed no password yet: PAM asks for it in its own words.
        let account = self.selected.and_then(|index| self.accounts.get(index));
        let (username, secret) = match account {
            Some(account) => (account.user.clone(), Some(typed)),
            None => (std::mem::take(&mut *typed), None),
        };
        if secret.is_none() && !typed_name_is_valid(&username) {
            let text = tr("Enter a user name of at most 256 bytes, without control characters.");
            return self.show_error(ui, text);
        }
        // greetd still has the previous sign-in, which the person left: never two at once.
        let Some(sign_in) = self.turn.begin() else {
            self.status = None;
            self.show_error(
                ui,
                tr("The previous sign-in has not ended yet. Wait, or restart the computer."),
            );
            self.refused = true;
            return;
        };
        self.notices.start();
        self.error = None;
        self.status = Some(tr("Signing in…"));
        self.wait(ui);
        let greetd = self.greetd.clone();
        bridge::sign_in(
            &self.runtime,
            &self.screen,
            greetd,
            sign_in,
            username,
            secret,
        );
    }

    /// Dropping the sender leaves the question unanswered: the conversation tells greetd to
    /// cancel the session, and the card goes back as it was.
    fn cancel(&mut self, ui: &mut Ui) {
        if self.pending.take().is_some() {
            self.wait(ui);
        }
    }

    /// Back to the list, also while greetd has the turn: PAM's open question goes unanswered,
    /// the conversation sends CancelSession as soon as greetd answers, and nothing the left
    /// sign-in says next is drawn. Nothing happens when its session is starting.
    fn go_back(&mut self, ui: &mut Ui) {
        let Some(w) = &self.widgets else {
            return;
        };
        if w.list.is_none() || !self.turn.leave() {
            return;
        }
        let row = w
            .rows
            .get(self.selected.unwrap_or(self.accounts.len()))
            .copied();
        self.pending = None;
        self.waiting = false;
        self.slow = false;
        self.status = None;
        self.error = None;
        drop(self.take_text(ui));
        self.on_list = true;
        self.show_card(ui);
        if let Some(row) = row {
            ui.select_row(row);
            ui.set_focus(Some(row));
        }
        ui.layout();
    }

    /// Escape on a card goes back to the list; without a list it cancels an open question, as
    /// the button does. False when there is neither.
    fn escape(&mut self, ui: &mut Ui) -> bool {
        if self.widgets.as_ref().is_some_and(|w| w.list.is_some()) {
            self.go_back(ui);
        } else if self.notices.cancellable {
            self.cancel(ui);
        } else {
            return false;
        }
        true
    }

    /// Shows and announces a failure in the greeter's own words, in place of the one shown.
    fn show_error(&mut self, ui: &mut Ui, text: String) {
        ui.announce(&text, Priority::Assertive);
        self.error = Some(text);
        self.refused = false;
        self.show_lines(ui);
    }

    /// The time and the date on the outputs without the card.
    fn show_clocks(&self, shell: &mut Shell) {
        for place in &self.placed.places {
            if let (Some(face), Some(clock)) = (place.face, place.clock) {
                if let Some(ui) = shell.ui_mut(face) {
                    show_time(ui, clock);
                    ui.layout();
                }
            }
        }
    }

    /// What the conversation and the worker sent since the last turn.
    fn receive(&mut self, shell: &mut Shell, card: SurfaceId) {
        while let Ok(message) = self.messages.try_recv() {
            if matches!(message, ToScreen::Tick) {
                self.show_clocks(shell);
            }
            let Some(ui) = shell.ui_mut(card) else {
                return;
            };
            if self.take(ui, message) {
                return shell.quit();
            }
            ui.layout();
        }
    }

    /// Draws `message` on the card; true when the session started, which ends the greeter. A
    /// message of the sign-in under way means that greetd answered and got the turn again.
    fn take(&mut self, ui: &mut Ui, message: ToScreen) -> bool {
        match message {
            ToScreen::Progress(attempt, text) if self.turn.owns(attempt) => {
                self.greetd_has_the_turn();
                self.status = Some(athanor_unit::text::line(&text, TEXT_CHARS));
                self.show_lines(ui);
            }
            ToScreen::Info(attempt, text) if self.turn.owns(attempt) => {
                self.greetd_has_the_turn();
                self.notices.info.push(text);
                self.show_notices(ui);
                self.show_lines(ui);
            }
            ToScreen::Error(attempt, text) if self.turn.owns(attempt) => {
                self.greetd_has_the_turn();
                self.notices.error.push(text);
                self.show_notices(ui);
                self.show_lines(ui);
            }
            ToScreen::Ask(attempt, prompt, reply) if self.turn.owns(attempt) => {
                self.ask(ui, prompt, reply);
            }
            // A sign-in the person left: its lines are not drawn, and its question is left
            // unanswered, which cancels it.
            ToScreen::Progress(..)
            | ToScreen::Info(..)
            | ToScreen::Error(..)
            | ToScreen::Ask(..) => {}
            ToScreen::Ended(attempt, outcome) => {
                // The person went back to the list meanwhile: the card is another's now.
                if !self.turn.end(attempt) {
                    // greetd is free again: a card that said it was not can be used.
                    if std::mem::take(&mut self.refused) {
                        self.error = None;
                        self.show_lines(ui);
                    }
                    return false;
                }
                match outcome {
                    Ok(Outcome::SignedIn) => return true,
                    // The person's own choice, not a failure: said plainly, not alerted.
                    Ok(Outcome::Cancelled) => {
                        self.reset(ui);
                        self.status = Some(tr("Sign-in was cancelled."));
                        self.show_lines(ui);
                    }
                    Err(reason) => {
                        self.notices.fail(&reason);
                        self.reset(ui);
                        self.status = None;
                        let reason = athanor_unit::text::lines(&reason, TEXT_CHARS);
                        self.show_error(ui, tr_with("Sign-in failed: {reason}", "reason", &reason));
                    }
                }
            }
            ToScreen::Slow(step) => {
                if self.waiting && step == self.step {
                    self.slow = true;
                    self.show_lines(ui);
                    ui.announce(&slow_text(), Priority::Polite);
                }
            }
            ToScreen::Typed => self.expire(ui),
            ToScreen::Power(which, failure) => {
                self.show_error(ui, power_text(which, failure));
            }
            ToScreen::Tick => self.show_clock(ui),
            ToScreen::Seal(read) => {
                self.seal = *read;
                if let Err(error) = self.show_seal(ui) {
                    self.failure.get_or_insert(error);
                }
            }
        }
        false
    }

    /// The variant with high contrast `on`, on every output: the card's colours, the clocks'
    /// and the hearths'.
    fn contrast(&mut self, shell: &mut Shell, on: bool) {
        self.variant = self.variant.with_high_contrast(on);
        if let Some(ui) = self.placed.card().and_then(|card| shell.ui_mut(card)) {
            ui.theme = theme(self.variant);
            self.paint(ui);
            ui.layout();
        }
        let picture = self.hearth_picture();
        for place in &self.placed.places {
            if let Some(ui) = place.hearth.and_then(|hearth| shell.ui_mut(hearth)) {
                *ui = hearth_ui(self.variant, picture.as_ref());
            }
        }
        let outputs = self.placed.places.iter().map(|place| place.output);
        let plain: Vec<u32> = outputs.filter(|&at| self.placed.card != Some(at)).collect();
        for output in plain {
            self.show_plain(shell, output);
        }
    }

    /// Puts the time and the date alone on `output`'s surface.
    fn show_plain(&mut self, shell: &mut Shell, output: u32) {
        let Some((face, area)) = self.placed.at(output).map(|place| (place.face, place.area))
        else {
            return;
        };
        let (plain, clock) = match self.plain(area.0) {
            Ok(plain) => plain,
            Err(error) => return shell.fail(error),
        };
        if let Some(ui) = face.and_then(|face| shell.ui_mut(face)) {
            *ui = plain;
        }
        if let Some(place) = self.placed.at(output) {
            place.clock = Some(clock);
        }
    }

    /// Builds the card on `output`'s surface, for its size, and gives that surface the keyboard.
    fn show_card_on(&mut self, shell: &mut Shell, output: u32) {
        let Some(place) = self.placed.at(output) else {
            return;
        };
        place.clock = None;
        let face = place.face;
        (self.size, self.scale) = place.area;
        let built = match self.build() {
            Ok(built) => built,
            Err(error) => return shell.fail(error),
        };
        let layout = shell.keyboard_layout();
        let Some(face) = face else {
            return;
        };
        if let Some(ui) = shell.ui_mut(face) {
            *ui = built;
            self.layout_chip(ui, layout);
        }
        if let Err(error) = shell.set_layer(face, &card_options(true)) {
            shell.fail(error);
        }
    }

    /// The card on `output` after the one it was on was lost, with what was typed. An open
    /// question goes unanswered, which cancels it, as when the card is laid out again.
    fn recover_card(&mut self, shell: &mut Shell, output: u32) {
        if self.pending.take().is_some() {
            self.greetd_has_the_turn();
        }
        self.show_card_on(shell, output);
    }

    /// The hearth for the variant, decoded once; none in high contrast, or when it cannot be
    /// read, which is logged and drawn as the flat fill.
    fn hearth_picture(&mut self) -> Option<Image> {
        let slot = usize::from(self.variant.is_dark());
        let kept = self.hearths.get(slot).and_then(Option::as_ref);
        if let Some(image) = kept.filter(|_| !self.variant.is_high_contrast()) {
            return Some(image.clone());
        }
        match hearth_image(self.variant)? {
            Ok(image) => {
                if let Some(kept) = self.hearths.get_mut(slot) {
                    *kept = Some(image.clone());
                }
                Some(image)
            }
            Err(error) => {
                tracing::warn!(%error, "the hearth cannot be shown; the greeter draws a flat fill");
                None
            }
        }
    }

    /// Asks logind for `which` over the bus that `connect` reaches; a failure comes back to the
    /// screen.
    fn power(
        &self,
        which: Power,
        connect: impl Future<Output = zbus::Result<zbus::Connection>> + Send + 'static,
    ) {
        let screen = self.screen.clone();
        self.runtime.spawn(async move {
            if let Err(failure) = power::request(which, connect).await {
                screen.send(ToScreen::Power(which, failure));
            }
        });
    }

    /// A key before the focused widget has it: the list takes its own; a card, Escape.
    fn pressed(&mut self, ui: &mut Ui, key: &Key, modifiers: KeyModifiers) -> bool {
        self.expire(ui);
        if self.on_list {
            return self.list_key(ui, key, modifiers);
        }
        *key == Key::Escape && self.escape(ui)
    }

    /// What the person did with a widget of the card or of the list.
    fn acted(&mut self, ui: &mut Ui, event: Event) {
        let Some(w) = &self.widgets else {
            return;
        };
        let f = &w.fields;
        match event {
            Event::Clicked(id) if id == f.back => self.go_back(ui),
            Event::Clicked(id) if id == f.submit => self.sign_in(ui),
            Event::Clicked(id) if id == f.cancel => self.cancel(ui),
            Event::Activated(id) if id == f.field => self.sign_in(ui),
            // A row chosen with the pointer opens its card; the keys are `list_key`'s.
            Event::Selected(id) => {
                if let Some(at) = w.rows.iter().position(|&row| row == id) {
                    let index = (at < self.accounts.len()).then_some(at);
                    self.open(ui, index);
                }
            }
            Event::Edited(id) if id == f.field => self.edited(ui),
            _ => {}
        }
    }

    /// A key on the list: Enter opens the card of the row, the arrows move between the rows,
    /// and a typed letter moves to the next entry whose name starts with it.
    fn list_key(&mut self, ui: &mut Ui, key: &Key, modifiers: KeyModifiers) -> bool {
        let Some(w) = &self.widgets else {
            return false;
        };
        let Some(at) = ui
            .focus()
            .and_then(|focus| w.rows.iter().position(|&r| r == focus))
        else {
            return false;
        };
        let last = w.rows.len().saturating_sub(1);
        let to = match key {
            Key::Enter => {
                let index = (at < self.accounts.len()).then_some(at);
                self.open(ui, index);
                return true;
            }
            Key::Up => at.saturating_sub(1),
            Key::Down => at.saturating_add(1).min(last),
            Key::Home => 0,
            Key::End => last,
            Key::Text(text) if !(modifiers.ctrl || modifiers.alt || modifiers.logo) => {
                let letter = text.chars().next().filter(|c| c.is_alphanumeric());
                match letter.and_then(|letter| next_match(&self.names, at, letter)) {
                    Some(index) => index,
                    None => return false,
                }
            }
            _ => return false,
        };
        if let Some(&row) = w.rows.get(to) {
            ui.select_row(row);
            ui.set_focus(Some(row));
            ui.layout();
        }
        true
    }
}

impl Application for Greeter {
    /// A surface on each output: the card on the first one announced, or on the next one when no
    /// output shows it (`Placement`), and the time and the date on the others.
    fn output(&mut self, output: &OutputInfo) -> Option<(Ui, LayerOptions)> {
        let area = measure(output);
        let card = self.placed.announced(output.id, area);
        let built = if card {
            (self.size, self.scale) = area;
            self.build()
        } else {
            self.plain(area.0).map(|(ui, clock)| {
                if let Some(place) = self.placed.at(output.id) {
                    place.clock = Some(clock);
                }
                ui
            })
        };
        match built {
            Ok(ui) => Some((ui, card_options(card))),
            Err(error) => {
                self.failure.get_or_insert(error);
                None
            }
        }
    }

    /// An output left: its hearth goes, and a card it had goes to another (`Placement::left`).
    fn output_left(&mut self, shell: &mut Shell, output: &OutputInfo) {
        let (hearth, to) = self.placed.left(output.id);
        if let Some(hearth) = hearth {
            shell.close(hearth);
        }
        if let Some(to) = to {
            self.recover_card(shell, to);
        }
    }

    /// A surface opened, or its output changed: the hearth opens under it, and it is laid out
    /// again for another size, where an open question goes unanswered, which cancels it.
    fn output_changed(&mut self, shell: &mut Shell, surface: SurfaceId, output: &OutputInfo) {
        let area = measure(output);
        let Some(place) = self.placed.at(output.id) else {
            return;
        };
        place.face = Some(surface);
        let resized = std::mem::replace(&mut place.area, area) != area;
        if place.hearth.is_none() {
            let picture = self.hearth_picture();
            let ui = hearth_ui(self.variant, picture.as_ref());
            match shell.open_layer(ui, hearth_options(), output.name.as_deref()) {
                Ok(hearth) => {
                    if let Some(place) = self.placed.at(output.id) {
                        place.hearth = Some(hearth);
                    }
                    // A picture, not a control: the screen reader reads the card alone.
                    if let Err(error) = shell.set_accessible(hearth, false) {
                        tracing::warn!(%error, "the hearth stays in the accessibility tree");
                    }
                }
                Err(error) => tracing::warn!(%error, "the hearth cannot open"),
            }
        }
        if self.placed.card() != Some(surface) {
            if resized {
                self.show_plain(shell, output.id);
            }
            return;
        }
        if resized {
            return self.recover_card(shell, output.id);
        }
        let layout = shell.keyboard_layout();
        if let Some(ui) = shell.ui_mut(surface) {
            self.layout_chip(ui, layout);
        }
    }

    /// The card follows the pointer to another output, unless something holds it where it is, the
    /// field's menu included, which a plain surface in its place would leave without its field; a
    /// move held back waits for the next entry (doc_lock_and_prompts.md, LP6). Unlike the lock's,
    /// the keys go where the compositor sends them: one typed while it moves the keyboard reaches
    /// the surface left, which takes none, and is lost, never shown.
    fn pointer(&mut self, shell: &mut Shell, surface: SurfaceId, inside: bool) {
        let Some(to) = self.placed.pointer(surface, inside) else {
            return;
        };
        let card = self
            .placed
            .card()
            .and_then(|card| Some((card, shell.ui(card)?)));
        let menu = shell.popup_parent();
        let Some(from) = card
            .filter(|&(card, ui)| !self.holds_card(ui) && menu != Some(card))
            .map(|(card, _)| card)
        else {
            return;
        };
        if let Some(left) = self.placed.card.replace(to) {
            self.show_plain(shell, left);
        }
        // The surface left gives the keyboard up first: the compositor then gives it to the one
        // that asks for it next.
        if let Err(error) = shell.set_layer(from, &card_options(false)) {
            return shell.fail(error);
        }
        self.show_card_on(shell, to);
    }

    fn layout_changed(&mut self, shell: &mut Shell) {
        let layout = shell.keyboard_layout();
        if let Some(ui) = self.placed.card().and_then(|card| shell.ui_mut(card)) {
            self.layout_chip(ui, layout);
        }
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if Some(surface) != self.placed.card() {
            return;
        }
        let Some(w) = &self.widgets else {
            return;
        };
        let (contrast, suspend, restart, shutdown) = (w.contrast, w.suspend, w.restart, w.shutdown);
        match event {
            Event::Clicked(id) if id == suspend => {
                return self.power(Power::Suspend, zbus::Connection::system());
            }
            Event::Clicked(id) if id == restart => {
                return self.power(Power::Restart, zbus::Connection::system());
            }
            Event::Clicked(id) if id == shutdown => {
                return self.power(Power::ShutDown, zbus::Connection::system());
            }
            Event::Toggled(id) if id == contrast => {
                let on = shell.ui(surface).is_some_and(|ui| ui.is_active(contrast));
                return self.contrast(shell, on);
            }
            _ => {}
        }
        if let Some(ui) = shell.ui_mut(surface) {
            self.acted(ui, event);
        }
    }

    fn key(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        key: &Key,
        modifiers: KeyModifiers,
    ) -> bool {
        if Some(surface) != self.placed.card() {
            return false;
        }
        let Some(ui) = shell.ui_mut(surface) else {
            return false;
        };
        self.pressed(ui, key, modifiers)
    }

    fn turn(&mut self, shell: &mut Shell) {
        if let Some(failure) = self.failure.take() {
            return shell.fail(failure);
        }
        if let Some(card) = self.placed.card() {
            self.receive(shell, card);
        }
        if let Some(failure) = self.failure.take() {
            shell.fail(failure);
        }
    }

    /// A layer closed: a card it had goes to another output (`Placement::closed`).
    fn closed(&mut self, shell: &mut Shell, surface: SurfaceId) {
        if let Some(to) = self.placed.closed(surface) {
            self.recover_card(shell, to);
        }
    }
}

/// Runs the greeter for `accounts` until a sign-in succeeds: Sal's loop
/// on this thread, the timers and the logind calls on `runtime`, each conversation with greetd on
/// a thread of its own. It ends with an error when
/// the compositor offers no layer shell (doc_shell.md, SH4: the greeter is a layer surface or
/// nothing), which replaces the GTK greeter's layer guard.
pub fn run(accounts: Vec<Account>, runtime: Handle) -> Result<(), Error> {
    let (ping, source) = calloop::ping::make_ping()?;
    let (sender, messages) = std::sync::mpsc::channel();
    let greeter = Greeter::new(accounts, runtime, Screen::new(sender, ping), messages);
    greeter.start_timers();
    athanor_sal::run_with(greeter, source)
}

/// The labels of the time and the date, empty, under what `ui` holds.
fn clock_labels(ui: &mut Ui) -> (WidgetId, WidgetId) {
    let clock = centred(ui, Ui::ROOT, Kind::Label(String::new()));
    ui.set_text_style(clock, style(CLOCK, 300));
    let date = centred(ui, Ui::ROOT, Kind::Label(String::new()));
    ui.set_text_style(date, style(DATE, 500));
    (clock, date)
}

/// The time and the date now, in the labels of [`clock_labels`].
fn show_time(ui: &mut Ui, (clock, date): (WidgetId, WidgetId)) {
    ui.set_text(clock, &now_text(CLOCK_FORMAT));
    ui.set_text(date, &now_text(&tr("%A %-d %B")));
}

/// `kind` centred across `parent`, a column: in the middle of a centre box.
fn centred(ui: &mut Ui, parent: WidgetId, kind: Kind) -> WidgetId {
    let line = ui.add(parent, Kind::CenterBox);
    ui.inline(line, [0.0, 0.0]);
    let id = ui.add(line, kind);
    ui.inline(line, [0.0, 0.0]);
    id
}

/// A wrapping line of small text at `weight` under `parent`: Calmo's `.greeter-status` and
/// `.greeter-error`.
fn small(ui: &mut Ui, parent: WidgetId, weight: u16) -> WidgetId {
    let label = ui.add(parent, Kind::Label(String::new()));
    ui.set_wrap(label, Some(Wrap::default()));
    ui.set_text_style(label, style(SMALL, weight));
    label
}

/// What the card says while greetd keeps the turn.
fn slow_text() -> String {
    tr("This is taking longer than usual. You can wait, or restart the computer.")
}

/// What the person reads of a power request that did not succeed.
fn power_text(which: Power, failure: Failure) -> String {
    match (failure, which) {
        (Failure::NoAnswer, _) => tr("The computer did not answer the request."),
        (Failure::Refused, Power::Suspend) => tr("The computer could not be suspended."),
        (Failure::Refused, Power::Restart) => tr("The computer could not be restarted."),
        (Failure::Refused, Power::ShutDown) => tr("The computer could not be shut down."),
    }
}

/// The password field's accessible name on `account`'s card.
fn password_name(account: &Account) -> String {
    let name = athanor_unit::text::line(&account.full_name, TEXT_CHARS);
    tr_with("Password for {name}", "name", &name)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::time::Instant;

    use greetd_ipc::{AuthMessageType, Response};
    use tokio::task::AbortHandle;

    use super::*;

    /// A greeter listing one account, with no compositor, whose runtime runs nothing.
    fn greeter() -> (Greeter, tokio::runtime::Runtime, calloop::ping::PingSource) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let (greeter, source) = greeter_on(runtime.handle().clone());
        (greeter, runtime, source)
    }

    /// The same on a runtime with its one worker, as main.rs builds it.
    fn greeter_that_runs() -> (Greeter, tokio::runtime::Runtime, calloop::ping::PingSource) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let (greeter, source) = greeter_on(runtime.handle().clone());
        (greeter, runtime, source)
    }

    fn greeter_on(runtime: Handle) -> (Greeter, calloop::ping::PingSource) {
        let (ping, source) = calloop::ping::make_ping().expect("a ping");
        let (sender, messages) = std::sync::mpsc::channel();
        let accounts = vec![Account {
            user: "rig".into(),
            full_name: "Rig".into(),
            shows_user: false,
        }];
        let screen = Screen::new(sender, ping);
        (Greeter::new(accounts, runtime, screen, messages), source)
    }

    /// A greetd on a socket of its own, which the greeter reaches from here on.
    fn greetd(greeter: &mut Greeter, name: &str) -> UnixListener {
        let path = std::env::temp_dir().join(format!("greeter-ui-{name}-{}", std::process::id()));
        // Left by an earlier run with this process's number, if any.
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).expect("the socket");
        greeter.greetd = path;
        listener
    }

    /// The next request that reaches `greetd`, on a connection of its own.
    fn request(greetd: &UnixListener) -> (UnixStream, serde_json::Value) {
        let (mut stream, _) = greetd.accept().expect("the greeter connects");
        let request = read(&mut stream);
        (stream, request)
    }

    fn read(stream: &mut UnixStream) -> serde_json::Value {
        let mut len = [0; 4];
        stream.read_exact(&mut len).expect("a length");
        let mut frame = vec![0; u32::from_ne_bytes(len) as usize];
        stream.read_exact(&mut frame).expect("a frame");
        serde_json::from_slice(&frame).expect("a request")
    }

    fn reply(stream: &mut UnixStream, reply: &Response) {
        let frame = serde_json::to_vec(reply).expect("a reply");
        let len = (frame.len() as u32).to_ne_bytes();
        stream.write_all(&len).expect("the length");
        stream.write_all(&frame).expect("the reply");
    }

    fn password_question() -> Response {
        Response::AuthMessage {
            auth_message_type: AuthMessageType::Secret,
            auth_message: "Password: ".into(),
        }
    }

    /// Draws the next message for the card, as `receive` does; true when the session started.
    fn draw(greeter: &mut Greeter, ui: &mut Ui) -> bool {
        let message = greeter
            .messages
            .recv_timeout(Duration::from_secs(20))
            .expect("a message for the card");
        greeter.take(ui, message)
    }

    /// The text of the label `id` as it shows, None when it is hidden.
    fn shown(ui: &Ui, id: WidgetId) -> Option<&str> {
        match &ui.widget(id).kind {
            Kind::Label(text) => ui.is_visible(id).then_some(text),
            _ => panic!("not a label"),
        }
    }

    const SLOW: &str = "This is taking longer than usual. You can wait, or restart the computer.";

    /// A sign-in whose card has said that greetd is slow: the greeter, its runtime and its ping,
    /// the card, the greetd that has not answered yet, and its connection.
    #[allow(clippy::type_complexity)] // one fixture, taken apart by each test
    fn slow_sign_in(
        name: &str,
    ) -> (
        (Greeter, tokio::runtime::Runtime, calloop::ping::PingSource),
        Ui,
        UnixListener,
        UnixStream,
    ) {
        let (mut greeter, runtime, ping) = greeter_that_runs();
        greeter.slow_after = Duration::from_millis(50);
        let greetd = greetd(&mut greeter, name);
        let mut ui = greeter.build().expect("the card");
        typed(&greeter, &mut ui, "hunter2");
        greeter.sign_in(&mut ui);
        let status = greeter.widgets.as_ref().expect("the widgets").status;
        assert_eq!(shown(&ui, status), Some("Signing in…"), "not slow yet");
        let (stream, _) = request(&greetd);
        assert!(!draw(&mut greeter, &mut ui));
        assert_eq!(shown(&ui, status), Some(SLOW));
        ((greeter, runtime, ping), ui, greetd, stream)
    }

    /// The card's field, with `text` typed in it.
    fn typed(greeter: &Greeter, ui: &mut Ui, text: &str) -> WidgetId {
        let field = greeter.widgets.as_ref().expect("the widgets").fields.field;
        ui.set_field_text(field, text);
        field
    }

    const AREA: Area = ((1920.0, 1080.0), 1);

    /// Outputs 1 and 2, whose faces are surfaces 10 and 20 over the hearths 11 and 21, with the
    /// card on 1.
    fn placed_on_two() -> Placement<u32> {
        let mut placed = Placement::new();
        for (output, card) in [(1, true), (2, false)] {
            assert_eq!(
                placed.announced(output, AREA),
                card,
                "the first takes the card"
            );
            let place = placed.at(output).expect("a place");
            (place.face, place.hearth) = (Some(output * 10), Some(output * 10 + 1));
        }
        assert_eq!(placed.card(), Some(10));
        placed
    }

    #[test]
    fn the_card_follows_the_pointer_to_the_face_it_enters() {
        let mut placed = placed_on_two();
        assert_eq!(placed.pointer(10, true), None, "the card's own");
        assert_eq!(placed.pointer(10, false), None);
        assert_eq!(placed.under_pointer, None);
        assert_eq!(placed.pointer(99, true), None, "a popup of the card");
        assert_eq!(placed.under_pointer, None);
        assert_eq!(placed.pointer(20, true), Some(2));
        placed.card = Some(2);
        assert_eq!(placed.card(), Some(20));
        assert_eq!(placed.pointer(20, true), None, "it is there already");
        assert!(!placed.announced(3, AREA), "a new output does not take it");
    }

    #[test]
    fn the_card_follows_when_its_output_goes_in_either_order() {
        // Sulphur's order: the layers close, then the output leaves.
        let mut placed = placed_on_two();
        assert_eq!(placed.closed(11), None, "a hearth");
        assert_eq!(placed.closed(10), Some(2), "at once");
        assert_eq!(placed.card(), Some(20));
        assert_eq!(placed.left(1), (None, None), "once");
        // The output first, then its layers.
        let mut placed = placed_on_two();
        assert_eq!(placed.left(1), (Some(11), Some(2)));
        assert_eq!(placed.closed(10), None, "once");
        // An output without the card.
        let mut placed = placed_on_two();
        assert_eq!(placed.closed(20), None);
        assert_eq!(placed.left(2), (Some(21), None));
        assert_eq!(placed.card(), Some(10));
    }

    #[test]
    fn the_card_follows_the_pointer_when_its_output_goes_and_not_the_first_left() {
        let mut placed = placed_on_two();
        assert!(!placed.announced(3, AREA));
        placed.at(3).expect("a place").face = Some(30);
        assert_eq!(
            placed.pointer(30, true),
            Some(3),
            "held back by the text, say"
        );
        assert_eq!(placed.closed(10), Some(3));
        // The pointer's own goes: the first one left.
        assert_eq!(placed.closed(30), Some(2));
        assert_eq!(placed.under_pointer, None);
    }

    #[test]
    fn the_card_follows_on_the_next_output_when_the_only_one_goes() {
        for closed_first in [true, false] {
            let mut placed = Placement::new();
            assert!(placed.announced(1, AREA));
            placed.at(1).expect("a place").face = Some(10);
            if closed_first {
                assert_eq!(placed.closed(10), None, "nowhere to go");
                assert_eq!(placed.left(1), (None, None));
            } else {
                assert_eq!(placed.left(1), (None, None));
                assert_eq!(placed.closed(10), None);
            }
            assert_eq!(placed.card(), None);
            // The compositor may give it the global name of the one that left.
            assert!(placed.announced(1, AREA), "plugged in again");
            placed.at(1).expect("a place").face = Some(40);
            assert_eq!(placed.card(), Some(40));
        }
    }

    #[test]
    fn the_card_follows_never_to_an_output_that_refused_it() {
        let mut placed = placed_on_two();
        assert_eq!(placed.closed(20), None, "output 2 stays, with no face");
        assert_eq!(placed.closed(10), None, "neither can show it");
        assert_eq!(placed.card(), None);
        assert!(placed.announced(3, AREA), "the next one announced does");
    }

    #[test]
    fn the_card_follows_only_when_nothing_holds_it() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        assert!(!greeter.holds_card(&ui), "an empty field");
        let field = greeter.widgets.as_ref().expect("the widgets").fields.field;
        ui.set_field_text(field, "hunt");
        assert!(greeter.holds_card(&ui), "a password half typed");
        ui.set_field_text(field, "");
        greeter.wait(&mut ui);
        assert!(greeter.holds_card(&ui), "a sign-in under way");
        let (reply, _answer) = oneshot::channel();
        greeter.ask(&mut ui, Prompt::Secret("Code".into()), reply);
        assert!(greeter.holds_card(&ui), "PAM waits for an answer");
        greeter.open(&mut ui, None);
        assert!(!greeter.holds_card(&ui), "Other user, with no name yet");
        let field = greeter.widgets.as_ref().expect("the widgets").fields.field;
        ui.set_field_text(field, "ri");
        assert!(greeter.holds_card(&ui), "a user name half typed");
        ui.set_field_text(field, "");
        greeter.go_back(&mut ui);
        assert!(!greeter.holds_card(&ui), "the list");
    }

    #[test]
    fn the_card_follows_with_its_account_and_its_message() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        greeter.open(&mut ui, None);
        greeter.error = Some("Sign-in failed: no".into());
        greeter.size = (1280.0, 800.0);
        let ui = greeter.build().expect("the card on another output");
        let w = greeter.widgets.as_ref().expect("the widgets");
        let shown = |id| match &ui.widget(id).kind {
            Kind::Label(text) => text.clone(),
            _ => panic!("not a label"),
        };
        assert_eq!(shown(w.name), "Other user");
        assert_eq!(shown(w.error_text), "Sign-in failed: no");
        assert_eq!(ui.focus(), Some(w.fields.field), "ready to type in");
    }

    /// Where the card is not: the time and the date where the card shows them, and nothing that
    /// takes a key.
    #[test]
    fn the_card_follows_and_leaves_the_time_and_the_date() {
        let (mut greeter, _runtime, _ping) = greeter();
        greeter.size = AREA.0;
        let mut both = || {
            let card = greeter.build().expect("the card");
            let (ui, plain) = greeter.plain(AREA.0).expect("the clock");
            let w = greeter.widgets.as_ref().expect("the widgets");
            (card, (w.clock, w.date), ui, plain)
        };
        let mut seen = both();
        // The minute changed between the two: it does not again.
        if shown(&seen.0, seen.1 .0) != shown(&seen.2, seen.3 .0)
            || shown(&seen.0, seen.1 .1) != shown(&seen.2, seen.3 .1)
        {
            seen = both();
        }
        let (card, (time, day), ui, (clock, date)) = seen;
        for (id, beside) in [(clock, time), (date, day)] {
            assert!(shown(&ui, id).is_some_and(|text| !text.is_empty()));
            assert_eq!(shown(&ui, id), shown(&card, beside));
            assert_eq!(ui.widget(id).rect, card.widget(beside).rect);
        }
        assert_eq!(ui.focus(), None);
    }

    #[test]
    fn a_sign_in_that_waits_is_said_on_the_card() {
        let ((mut greeter, _runtime, _ping), mut ui, _greetd, mut stream) = slow_sign_in("waits");
        let status = greeter.widgets.as_ref().expect("the widgets").status;
        assert_eq!(ui.announcement(), Some((SLOW, Priority::Polite)));
        assert!(greeter.waiting, "nothing is cut");
        // greetd answers: the line goes, and the next step counts from its own start.
        reply(&mut stream, &password_question());
        assert!(!draw(&mut greeter, &mut ui));
        assert_eq!(shown(&ui, status), Some("Checking your credentials…"));
        assert!(!draw(&mut greeter, &mut ui));
        assert_eq!(shown(&ui, status), Some(SLOW));
        // The person takes as long as they like: a question of PAM's is not greetd's turn.
        let (reply, _answer) = oneshot::channel();
        greeter.ask(&mut ui, Prompt::Visible("Code".into()), reply);
        greeter.take(&mut ui, ToScreen::Slow(greeter.step));
        assert_eq!(shown(&ui, status), None);
        // Nor does a step that ended speak for the one under way.
        greeter.wait(&mut ui);
        greeter.take(&mut ui, ToScreen::Slow(greeter.step.wrapping_sub(1)));
        assert_eq!(shown(&ui, status), None);
    }

    #[test]
    fn a_slow_sign_in_still_opens_the_session() {
        let ((mut greeter, _runtime, _ping), mut ui, _greetd, mut stream) = slow_sign_in("opens");
        reply(&mut stream, &password_question());
        assert_eq!(read(&mut stream)["response"], "hunter2");
        reply(&mut stream, &Response::Success);
        assert_eq!(read(&mut stream)["type"], "start_session");
        // The session is starting: the card can no longer be left.
        greeter.go_back(&mut ui);
        assert!(!greeter.on_list && greeter.waiting);
        reply(&mut stream, &Response::Success);
        while !draw(&mut greeter, &mut ui) {}
    }

    #[test]
    fn back_leaves_a_sign_in_that_waits() {
        let ((mut greeter, _runtime, _ping), mut ui, _greetd, mut stream) = slow_sign_in("back");
        let w = greeter.widgets.as_ref().expect("the widgets");
        let (back, status, list) = (w.fields.back, w.status, w.list_page);
        assert!(ui.is_sensitive(back), "the button can be used");
        assert!(greeter.escape(&mut ui));
        assert!(greeter.on_list && ui.is_visible(list));
        assert_eq!(shown(&ui, status), None);
        // greetd answers at last: it is told to cancel, and the list does not change.
        reply(&mut stream, &password_question());
        assert_eq!(read(&mut stream)["type"], "cancel_session");
        reply(&mut stream, &Response::Success);
        while greeter.turn.begin().is_none() {
            assert!(!draw(&mut greeter, &mut ui), "no session started");
        }
        assert!(greeter.on_list && greeter.status.is_none() && greeter.error.is_none());
    }

    #[test]
    fn a_second_sign_in_says_why_it_cannot_start() {
        let ((mut greeter, _runtime, _ping), mut ui, greetd, mut stream) = slow_sign_in("second");
        greeter.go_back(&mut ui);
        greeter.open(&mut ui, Some(0));
        let field = typed(&greeter, &mut ui, "hunter2");
        greeter.sign_in(&mut ui);
        let why = "The previous sign-in has not ended yet. Wait, or restart the computer.";
        let error = greeter.widgets.as_ref().expect("the widgets").error_text;
        assert_eq!(shown(&ui, error), Some(why));
        assert_eq!(ui.announcement(), Some((why, Priority::Assertive)));
        assert_eq!(ui.password_text(field), Some(""), "as after any failure");
        assert!(!greeter.waiting, "the card can be used");
        greetd.set_nonblocking(true).expect("the listener");
        assert!(greetd.accept().is_err(), "never two at once");
        greetd.set_nonblocking(false).expect("the listener");
        // Once greetd has let the first one go, the second starts.
        reply(&mut stream, &Response::Success);
        assert_eq!(read(&mut stream)["type"], "cancel_session");
        reply(&mut stream, &Response::Success);
        assert!(!draw(&mut greeter, &mut ui), "no session started");
        assert_eq!(shown(&ui, error), None, "the person can go on");
        typed(&greeter, &mut ui, "hunter2");
        greeter.sign_in(&mut ui);
        assert_eq!(request(&greetd).1["type"], "create_session");
    }

    #[test]
    fn a_left_sign_in_that_ends_clears_no_other_error() {
        let ((mut greeter, _runtime, _ping), mut ui, _greetd, mut stream) = slow_sign_in("other");
        greeter.go_back(&mut ui);
        greeter.open(&mut ui, Some(0));
        typed(&greeter, &mut ui, "hunter2");
        greeter.sign_in(&mut ui);
        let error = greeter.widgets.as_ref().expect("the widgets").error_text;
        assert!(shown(&ui, error).is_some(), "refused");
        // A power request fails meanwhile: its text takes the place of the refusal.
        greeter.take(&mut ui, ToScreen::Power(Power::Suspend, Failure::Refused));
        let failed = "The computer could not be suspended.";
        assert_eq!(shown(&ui, error), Some(failed));
        reply(&mut stream, &Response::Success);
        assert_eq!(read(&mut stream)["type"], "cancel_session");
        reply(&mut stream, &Response::Success);
        assert!(!draw(&mut greeter, &mut ui), "no session started");
        assert_eq!(shown(&ui, error), Some(failed));
    }

    /// A logind that suspends, refuses to shut down and never answers a restart.
    struct FakeLogind;

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl FakeLogind {
        fn suspend(&self, _interactive: bool) {}
        fn power_off(&self, _interactive: bool) -> zbus::fdo::Result<()> {
            Err(zbus::fdo::Error::AccessDenied("no".into()))
        }
        async fn reboot(&self, _interactive: bool) {
            std::future::pending::<()>().await;
        }
    }

    #[test]
    fn a_power_request_without_an_answer_ends_and_is_told() {
        let (mut greeter, runtime, _ping) = greeter_that_runs();
        let mut ui = greeter.build().expect("the card");
        let (ours, theirs) = UnixStream::pair().expect("a socket pair");
        let (bus, _logind) = runtime.block_on(async {
            let logind = zbus::connection::Builder::unix_stream(theirs)
                .server(zbus::Guid::generate())
                .p2p()
                .serve_at("/org/freedesktop/login1", FakeLogind)
                .build();
            let greeter = zbus::connection::Builder::unix_stream(ours).p2p().build();
            let (greeter, logind) = tokio::join!(greeter, logind);
            (greeter.expect("the greeter's end"), logind.expect("logind"))
        });
        let connect = || std::future::ready(Ok(bus.clone()));
        let w = greeter.widgets.as_ref().expect("the widgets");
        let (error, list_error) = (w.error_text, w.list_error_text);

        let asked = std::time::Instant::now();
        greeter.power(Power::Restart, connect());
        assert!(!draw(&mut greeter, &mut ui));
        assert!(asked.elapsed() >= Duration::from_secs(5), "it had its time");
        let silent = "The computer did not answer the request.";
        assert_eq!(shown(&ui, error), Some(silent));
        assert_eq!(ui.announcement(), Some((silent, Priority::Assertive)));

        // Refused, on the list, which has a line of its own for it.
        greeter.go_back(&mut ui);
        assert_eq!(shown(&ui, list_error), None);
        greeter.power(Power::ShutDown, connect());
        assert!(!draw(&mut greeter, &mut ui));
        let refused = "The computer could not be shut down.";
        assert_eq!(shown(&ui, list_error), Some(refused));
        assert_eq!(ui.announcement(), Some((refused, Priority::Assertive)));
        assert_eq!(
            power_text(Power::Restart, Failure::Refused),
            "The computer could not be restarted."
        );
        assert_eq!(
            power_text(Power::Suspend, Failure::Refused),
            "The computer could not be suspended."
        );

        // A request that succeeds says nothing.
        let suspended = power::request(Power::Suspend, connect());
        assert_eq!(runtime.block_on(suspended), Ok(()));
    }

    #[test]
    fn enter_on_an_empty_password_field_starts_no_sign_in() {
        let (mut greeter, _runtime, _ping) = greeter_that_runs();
        let greetd = greetd(&mut greeter, "empty-password");
        let mut ui = greeter.build().expect("the card");
        greeter.sign_in(&mut ui);
        assert!(!greeter.waiting, "nothing was sent");
        assert!(
            greeter.status.is_none() && greeter.error.is_none(),
            "nothing is said"
        );
        assert_eq!(ui.announcement(), None);
        // The same field, filled, signs in: the first request is this one's.
        typed(&greeter, &mut ui, "hunter2");
        greeter.sign_in(&mut ui);
        assert!(greeter.waiting && greeter.turn.owns(1), "the first sign-in");
        let (_stream, request) = request(&greetd);
        assert_eq!(request["type"], "create_session");
        assert_eq!(request["username"], "rig");
    }

    #[test]
    fn enter_on_an_empty_hidden_question_leaves_it_open() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        let (reply, mut answer) = oneshot::channel();
        greeter.ask(&mut ui, Prompt::Secret("Code".into()), reply);
        greeter.sign_in(&mut ui);
        assert!(!greeter.waiting && greeter.notices.cancellable);
        assert_eq!(
            answer.try_recv(),
            Err(oneshot::error::TryRecvError::Empty),
            "neither answered nor dropped"
        );
        typed(&greeter, &mut ui, "493021");
        greeter.sign_in(&mut ui);
        assert_eq!(answer.try_recv().expect("the answer").as_str(), "493021");
    }

    #[test]
    fn an_empty_visible_answer_is_sent() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        let (reply, mut answer) = oneshot::channel();
        greeter.ask(&mut ui, Prompt::Visible("Press Enter".into()), reply);
        greeter.sign_in(&mut ui);
        assert_eq!(answer.try_recv().expect("the answer").as_str(), "");
    }

    /// A key of the person's, by the driver's way: the greeter first, then the focused widget.
    fn press(greeter: &mut Greeter, ui: &mut Ui, key: Key) {
        if greeter.pressed(ui, &key, KeyModifiers::default()) {
            return;
        }
        if let Some(event) = ui.key(key) {
            greeter.acted(ui, event);
        }
    }

    fn press_text(greeter: &mut Greeter, ui: &mut Ui, text: &str) {
        for letter in text.chars() {
            press(greeter, ui, Key::Text(letter.into()));
        }
    }

    /// How many seconds the text in the field has left, None when no time runs.
    fn left(greeter: &Greeter) -> Option<i64> {
        let fields = &greeter.widgets.as_ref().expect("the widgets").fields;
        let kept = fields.kept.as_ref();
        kept.map(|kept| kept.until - boottime().expect("the clock"))
    }

    /// The text in the field has `left` seconds left from now on, as if the others had gone by.
    fn leave(greeter: &mut Greeter, left: i64) {
        let fields = &mut greeter.widgets.as_mut().expect("the widgets").fields;
        let kept = fields.kept.as_mut().expect("a time runs");
        kept.until = boottime().expect("the clock") + left;
    }

    /// The card's password field and its text.
    fn password(greeter: &Greeter, ui: &Ui) -> String {
        let field = greeter.widgets.as_ref().expect("the widgets").fields.field;
        ui.password_text(field).expect("a password field").into()
    }

    #[test]
    fn a_password_nobody_submits_leaves_the_field_after_two_minutes() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        assert_eq!(left(&greeter), None, "an empty field has no time");
        press_text(&mut greeter, &mut ui, "hunter2");
        // The clock is read again in `left`: a second may have ended meanwhile.
        assert!(matches!(left(&greeter), Some(119 | 120)));
        leave(&mut greeter, 2);
        greeter.take(&mut ui, ToScreen::Typed);
        assert_eq!(password(&greeter, &ui), "hunter2", "not before its time");
        let field = greeter.widgets.as_ref().expect("the widgets").fields.field;
        assert!(greeter.holds_card(&ui));
        greeter.error = Some("Sign-in failed: no".into());
        leave(&mut greeter, 0);
        greeter.take(&mut ui, ToScreen::Typed);
        assert_eq!(password(&greeter, &ui), "");
        assert_eq!(left(&greeter), None);
        assert_eq!(ui.focus(), Some(field), "ready to type in");
        assert_eq!(ui.announcement(), None, "nothing interrupts the reader");
        assert!(greeter.error.is_some(), "the message stays");
        assert!(!greeter.holds_card(&ui), "the card follows the pointer");
    }

    #[test]
    fn each_change_gives_the_password_its_whole_time_again() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        press_text(&mut greeter, &mut ui, "hunter2");
        for key in [Key::Text("x".into()), Key::Backspace] {
            leave(&mut greeter, 20);
            press(&mut greeter, &mut ui, key);
            assert!(matches!(left(&greeter), Some(119 | 120)));
        }
        // A key that changes nothing gives no time.
        leave(&mut greeter, 20);
        press(&mut greeter, &mut ui, Key::Left);
        assert!(matches!(left(&greeter), Some(19 | 20)));
        assert_eq!(password(&greeter, &ui), "hunter2");
        // A field emptied by hand has none.
        press(&mut greeter, &mut ui, Key::End);
        for _ in "hunter2".chars() {
            press(&mut greeter, &mut ui, Key::Backspace);
        }
        assert_eq!(left(&greeter), None);
    }

    #[test]
    fn the_first_key_after_the_time_finds_an_empty_field() {
        let (mut greeter, _runtime, _ping) = greeter_that_runs();
        let greetd = greetd(&mut greeter, "after-the-time");
        greetd.set_nonblocking(true).expect("the listener");
        let mut ui = greeter.build().expect("the card");
        press_text(&mut greeter, &mut ui, "hunter2");
        leave(&mut greeter, 0);
        press_text(&mut greeter, &mut ui, "n");
        assert_eq!(password(&greeter, &ui), "n", "not joined to the old text");
        // Enter and the button submit nothing.
        for by_key in [true, false] {
            leave(&mut greeter, 0);
            if by_key {
                press(&mut greeter, &mut ui, Key::Enter);
            } else {
                greeter.sign_in(&mut ui);
            }
            assert_eq!(password(&greeter, &ui), "");
            assert!(!greeter.waiting && greetd.accept().is_err());
            press_text(&mut greeter, &mut ui, "n");
        }
        // Nor does a change that comes with no key join the old text.
        leave(&mut greeter, 0);
        typed(&greeter, &mut ui, "nnew");
        greeter.edited(&mut ui);
        assert_eq!(password(&greeter, &ui), "");
    }

    #[test]
    fn a_hidden_answer_leaves_the_field_and_its_question_stays_open() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        let (reply, mut answer) = oneshot::channel();
        greeter.ask(&mut ui, Prompt::Secret("Code".into()), reply);
        press_text(&mut greeter, &mut ui, "493021");
        leave(&mut greeter, 0);
        greeter.take(&mut ui, ToScreen::Typed);
        assert_eq!(password(&greeter, &ui), "");
        assert!(!greeter.waiting && greeter.notices.cancellable);
        assert_eq!(
            answer.try_recv(),
            Err(oneshot::error::TryRecvError::Empty),
            "neither answered nor dropped"
        );
        press_text(&mut greeter, &mut ui, "118");
        press(&mut greeter, &mut ui, Key::Enter);
        assert_eq!(answer.try_recv().expect("the answer").as_str(), "118");
    }

    /// `msgid` in the languages the greeter is seen in: English, the catalog it ships and the
    /// test's German one.
    fn wordings(msgid: &str) -> [String; 3] {
        let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let translated = |catalog: &str| {
            let catalog = std::fs::read_to_string(crate_dir.join(catalog)).expect("the catalog");
            let wanted = format!("msgid \"{msgid}\"\nmsgstr \"");
            let (_, after) = catalog.split_once(&wanted).expect("translated");
            after.split_once('"').expect("a closing quote").0.to_owned()
        };
        [
            msgid.to_owned(),
            translated("po/it.po"),
            translated("../../../test/shell/locale/de.po"),
        ]
    }

    /// PAM's question brings "Cancel" onto a card laid out without it: the surface stays as wide
    /// as its output, with "Shut down" and the seal whole on it.
    #[test]
    fn a_question_leaves_the_card_as_wide_as_its_output() {
        // 1280x720, 1366x768 and 1920x1080, then the same at 200 %.
        let outputs = [
            (1280.0, 720.0),
            (1366.0, 768.0),
            (1920.0, 1080.0),
            (640.0, 360.0),
            (683.0, 384.0),
            (960.0, 540.0),
        ];
        let words = wordings("Cancel")
            .into_iter()
            .zip(wordings("System image verified"));
        let texts: Vec<_> = words
            .flat_map(|text| [(text.clone(), false), (text, true)])
            .collect();
        let mut cut = Vec::new();
        for output in outputs {
            for ((cancel, seal), rtl) in &texts {
                let (mut greeter, _runtime, _ping) = greeter();
                greeter.size = output;
                let mut ui = greeter.build().expect("the card");
                ui.rtl = *rtl;
                let w = greeter.widgets.as_ref().expect("the widgets");
                ui.set_text(w.seal_words, seal);
                greeter.layout_chip(&mut ui, Some((0, "English (US, intl.)".into())));
                greeter.notices.info = vec!["You must change your password now.".into()];
                let (reply, _answer) = oneshot::channel();
                greeter.ask(&mut ui, Prompt::Secret("New password: ".into()), reply);
                let w = greeter.widgets.as_ref().expect("the widgets");
                ui.set_text(w.fields.cancel, cancel);
                greeter.show_card(&mut ui);
                press_text(&mut greeter, &mut ui, "hunter2");
                greeter.show_card(&mut ui);
                assert_eq!(password(&greeter, &ui), "hunter2");
                let w = greeter.widgets.as_ref().expect("the widgets");
                assert_eq!(ui.focus(), Some(w.fields.field));
                let state = format!("{output:?}, {cancel}, right to left {rtl}");
                if ui.size().0 != output.0 {
                    cut.push(format!("{state}: the surface is {:?}", ui.size()));
                }
                for (name, id) in [
                    ("the seal", w.seal_image),
                    ("the seal's words", w.seal_words),
                    ("the field", w.fields.field),
                    ("Cancel", w.fields.cancel),
                    ("the layout", w.layout),
                    ("Shut down", w.shutdown),
                ] {
                    let r = ui.widget(id).rect;
                    // Lower outputs cut the card at their bottom, with a question or without.
                    let below = output.1 >= 540.0 && r.bottom() > output.1;
                    if r.x < 0.0 || r.x + r.w > output.0 || r.y < 0.0 || below {
                        cut.push(format!("{state}: {name} at {r:?}"));
                    }
                }
            }
        }
        assert!(cut.is_empty(), "{} cut: {cut:#?}", cut.len());
    }

    /// The card is as wide as what it shows needs: wider while the question is open, and as
    /// before once it ends; and a card laid out on the list fits the field its account opens.
    #[test]
    fn the_card_grows_and_shrinks_with_what_it_shows() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        let island = greeter.widgets.as_ref().expect("the widgets").island;
        let width = |ui: &Ui| ui.island_fill(island).expect("a card").w;
        let before = width(&ui);
        let (reply, _answer) = oneshot::channel();
        greeter.ask(&mut ui, Prompt::Secret("Code".into()), reply);
        assert!(width(&ui) > before);
        greeter.reset(&mut ui);
        assert_eq!(width(&ui), before);
        greeter.on_list = true;
        let mut ui = greeter.build().expect("the card on the list");
        greeter.open(&mut ui, Some(0));
        assert_eq!(ui.size().0, greeter.size.0);
    }

    #[test]
    fn a_user_name_and_a_visible_answer_stay_in_the_field() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        for question in [false, true] {
            if question {
                let (reply, _answer) = oneshot::channel();
                greeter.ask(&mut ui, Prompt::Visible("Badge".into()), reply);
            } else {
                greeter.open(&mut ui, None);
            }
            press_text(&mut greeter, &mut ui, "rig");
            assert_eq!(left(&greeter), None, "no time runs");
            greeter.take(&mut ui, ToScreen::Typed);
            let field = greeter.widgets.as_ref().expect("the widgets").fields.field;
            assert_eq!(ui.field_text(field).as_deref(), Some("rig"));
        }
    }

    #[test]
    fn a_card_built_on_another_output_starts_with_no_text_and_no_time() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        press_text(&mut greeter, &mut ui, "hunter2");
        leave(&mut greeter, 0);
        let mut ui = greeter.build().expect("the card on another output");
        assert_eq!(left(&greeter), None);
        // The timer of the text left behind ends nothing here.
        press_text(&mut greeter, &mut ui, "new");
        greeter.take(&mut ui, ToScreen::Typed);
        assert_eq!(password(&greeter, &ui), "new");
        leave(&mut greeter, 0);
        greeter.take(&mut ui, ToScreen::Typed);
        assert_eq!(password(&greeter, &ui), "");
    }

    #[test]
    fn a_sleep_that_outlasts_the_time_empties_the_field_about_a_second_later() {
        static SLEPT: AtomicI64 = AtomicI64::new(0);
        let (mut greeter, _runtime, _ping) = greeter_that_runs();
        greeter.clock = || Ok(boottime()? + SLEPT.load(Ordering::Relaxed));
        let mut ui = greeter.build().expect("the card");
        press_text(&mut greeter, &mut ui, "hunter2");
        let early = greeter.messages.recv_timeout(Duration::from_millis(1500));
        assert!(early.is_err(), "not before its time");
        SLEPT.store(120, Ordering::Relaxed);
        let message = greeter.messages.recv_timeout(Duration::from_secs(20));
        assert!(!greeter.take(&mut ui, message.expect("the timer's message")));
        assert_eq!(password(&greeter, &ui), "");
        // Seven keys, one timer: another would have sent within its next second.
        let more = greeter.messages.recv_timeout(Duration::from_secs(3));
        assert!(more.is_err(), "one timer, not seven");
    }

    #[test]
    fn a_clock_that_cannot_be_read_keeps_no_text() {
        let (mut greeter, _runtime, _ping) = greeter_that_runs();
        greeter.clock = || Err(std::io::ErrorKind::Unsupported.into());
        let mut ui = greeter.build().expect("the card");
        press_text(&mut greeter, &mut ui, "h");
        let message = greeter.messages.recv_timeout(Duration::from_secs(20));
        assert!(!greeter.take(&mut ui, message.expect("the timer's message")));
        assert_eq!(password(&greeter, &ui), "");
    }

    /// The timer of the text in the field, which holds one.
    fn timer(greeter: &Greeter) -> AbortHandle {
        let fields = &greeter.widgets.as_ref().expect("the widgets").fields;
        let kept = fields.kept.as_ref().expect("a time runs");
        kept.timer.abort_handle()
    }

    /// The field has no text, no time, and `timer`, which it had, has ended.
    fn assert_no_time(greeter: &Greeter, ui: &Ui, timer: &AbortHandle) {
        assert_eq!(password(greeter, ui), "");
        assert_eq!(left(greeter), None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !timer.is_finished() {
            assert!(Instant::now() < deadline, "the timer still runs");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn no_time_runs_once_a_password_is_submitted() {
        let (mut greeter, _runtime, _ping) = greeter_that_runs();
        let greetd = greetd(&mut greeter, "submitted");
        let mut ui = greeter.build().expect("the card");
        press_text(&mut greeter, &mut ui, "hunter2");
        let first = timer(&greeter);
        press(&mut greeter, &mut ui, Key::Enter);
        assert_no_time(&greeter, &ui, &first);
        let (mut stream, _) = request(&greetd);
        reply(&mut stream, &password_question());
        assert_eq!(read(&mut stream)["response"], "hunter2", "sent whole");
        // Nor once the card says that greetd still has the sign-in the person left.
        greeter.go_back(&mut ui);
        greeter.open(&mut ui, Some(0));
        press_text(&mut greeter, &mut ui, "hunter2");
        let second = timer(&greeter);
        let submit = greeter.widgets.as_ref().expect("the widgets").fields.submit;
        greeter.acted(&mut ui, Event::Clicked(submit));
        assert!(greeter.refused);
        assert_no_time(&greeter, &ui, &second);
    }

    #[test]
    fn no_time_runs_once_a_question_is_answered() {
        let (mut greeter, _runtime, _ping) = greeter_that_runs();
        let mut ui = greeter.build().expect("the card");
        let (reply, mut answer) = oneshot::channel();
        greeter.ask(&mut ui, Prompt::Secret("Code".into()), reply);
        press_text(&mut greeter, &mut ui, "493021");
        let timer = timer(&greeter);
        press(&mut greeter, &mut ui, Key::Enter);
        assert_eq!(answer.try_recv().expect("the answer").as_str(), "493021");
        assert_no_time(&greeter, &ui, &timer);
    }

    #[test]
    fn no_time_runs_once_the_field_is_left_or_built_again() {
        let (mut greeter, _runtime, _ping) = greeter_that_runs();
        let mut ui = greeter.build().expect("the card");
        press_text(&mut greeter, &mut ui, "hunter2");
        let left_behind = timer(&greeter);
        let back = greeter.widgets.as_ref().expect("the widgets").fields.back;
        greeter.acted(&mut ui, Event::Clicked(back));
        assert!(greeter.on_list);
        assert_no_time(&greeter, &ui, &left_behind);
        // The field of a question takes the place of the one with the text.
        greeter.open(&mut ui, Some(0));
        press_text(&mut greeter, &mut ui, "hunter2");
        let replaced = timer(&greeter);
        let (reply, _answer) = oneshot::channel();
        greeter.ask(&mut ui, Prompt::Secret("Code".into()), reply);
        assert_no_time(&greeter, &ui, &replaced);
        // As does the card built on another output.
        press_text(&mut greeter, &mut ui, "493021");
        let moved = timer(&greeter);
        let ui = greeter.build().expect("the card on another output");
        assert_no_time(&greeter, &ui, &moved);
    }

    #[test]
    fn no_session_menu_stands_between_the_field_and_sign_in() {
        let (mut greeter, _runtime, _ping) = greeter();
        let mut ui = greeter.build().expect("the card");
        let fields = &greeter.widgets.as_ref().expect("the widgets").fields;
        assert_eq!(
            ui.focus(),
            Some(fields.field),
            "the default card's field has the focus"
        );
        assert!(ui.password_text(fields.field).is_some(), "a password field");
        ui.key(Key::Tab);
        assert_eq!(
            ui.focus(),
            Some(fields.submit),
            "the greeter offers one session and no menu (doc_session.md, SN14)"
        );
    }
}
