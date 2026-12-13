//! The greeter's screen on Sal (doc_shell.md, section 3; the plan of 2026-11-26, P3).
//!
//! Two layer surfaces on the output the compositor announces first, which move to another
//! when that output leaves (`Placement`): the hearth, the prebuilt
//! picture the wallpaper draws (`athanor_wallpaper::HEARTH_DIR`), on the top layer, and the
//! card over it on the overlay layer, with the keyboard exclusive. The colours are Calmo's for
//! the variant ATHANOR_GREETER_VARIANT names and the high-contrast toggle (doc_shell.md, SH5);
//! the greeter reads no user setting. Every interactive widget carries an accessible name and
//! every string goes through gettext (SH13). Text from PAM, NSS and the seal is plain text,
//! made one line or several by `athanor_unit::text` before it is shown.
//!
//! The greetd conversation runs on the tokio worker and reaches the screen through
//! [`crate::bridge`]. The password is typed into Sal's trusted field, lent once into a
//! `Zeroizing<String>` when it is sent, and the field cleared ([`take_password`]).

use std::sync::mpsc::Receiver;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use athanor_sal::driver::{Anchor, KeyboardInteractivity, Layer, OutputInfo};
use athanor_sal::{
    Align, Application, Error, Event, FieldAidNames, IconTheme, Image, Key, KeyModifiers, Kind,
    LayerOptions, Priority, Rgba, Shell, Side, SurfaceId, Symbolic, TextStyle, Theme, Ui, WidgetId,
    Wrap,
};
use athanor_style::appearance::Appearance;
use athanor_style::sal;
use athanor_style::variant::Variant;
use athanor_trust_state::{ReadError, State};
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::accounts::{typed_name_is_valid, Account};
use crate::auth::{authenticate_interactive, Outcome, Prompt, Session};
use crate::bridge::{Bridge, Checked, Screen, ToScreen};
use crate::i18n::{tr, tr_with};
use crate::model::{
    next_match, now_text, seal_retry, until_next_minute, Notices, Turn, CLOCK_FORMAT,
    SEAL_AGAIN_SECS,
};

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

/// The variant ATHANOR_GREETER_VARIANT names; light otherwise.
fn initial_variant() -> Variant {
    std::env::var("ATHANOR_GREETER_VARIANT")
        .ok()
        .and_then(|name| Variant::from_name(&name))
        .unwrap_or(Variant::Light)
}

/// Calmo's colours for `variant`, with the factory accent: the greeter reads no user setting.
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

fn card_options() -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = "greeter".into();
    options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
    options.keyboard = KeyboardInteractivity::Exclusive;
    options
}

fn hearth_options() -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Top);
    options.namespace = "greeter-background".into();
    options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
    options.exclusive_zone = -1;
    options
}

/// The size of `output` in logical pixels, and the scale its icons are drawn at.
fn measure(output: &OutputInfo) -> ((f32, f32), u16) {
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

#[derive(Clone, Copy)]
enum Power {
    Suspend,
    Restart,
    ShutDown,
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

/// The widgets of the card's field row, built again at each question: a field's name is set
/// when it is added.
struct FieldRow {
    back: WidgetId,
    field: WidgetId,
    /// Whether `field` is a password field, whose text [`take_password`] reads.
    secret: bool,
    session: Option<WidgetId>,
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

/// The open session menu: its popup and its entries.
struct Menu {
    popup: SurfaceId,
    entries: Vec<(WidgetId, Session)>,
}

/// Where the card stands: the output it was asked for, the card once it opened there, and the
/// hearth under it. Generic over the surface, so that its tests need no compositor.
#[derive(Debug)]
struct Placement<S> {
    output: Option<u32>,
    card: Option<S>,
    hearth: Option<S>,
    /// The card closed without the greeter asking while `output` was still announced: it opens
    /// again when Sal tells that output left. A compositor may close a layer before it withdraws
    /// the output (Sulphur does), so the close alone does not tell an unplug from a refusal, and
    /// the output's name does not tell it later: the next output announced may take the same.
    lost: bool,
}

/// What follows a surface that closed without the greeter asking, or an output that left.
#[derive(Debug, PartialEq, Eq)]
enum AfterClose<S> {
    /// Nothing: another surface or output, or a lost card whose output is still announced,
    /// which the compositor would refuse again (Sal asks for none there until it leaves).
    Nothing,
    /// The lost card's output left: close the hearth if it is still open, and open the card
    /// again on the output `on`, or, for `None`, on the next output announced.
    Reopen { hearth: Option<S>, on: Option<u32> },
}

impl<S: Copy + Eq> Placement<S> {
    const fn new() -> Self {
        Placement {
            output: None,
            card: None,
            hearth: None,
            lost: false,
        }
    }

    /// Whether the card goes on `output`, announced now: only while no output has it.
    fn ask(&mut self, output: u32) -> bool {
        if self.output.is_some() {
            return false;
        }
        self.output = Some(output);
        true
    }

    /// `surface` opened on `output`, or its output changed: whether it is the card.
    fn opened(&mut self, surface: S, output: u32) -> bool {
        if self.output != Some(output) {
            return false;
        }
        self.card = Some(surface);
        true
    }

    /// `surface` closed without the greeter asking, with `outputs` still announced. Without
    /// this, a card whose output left would leave every output without a sign-in. A card whose
    /// output is no longer announced, which Sal closes once it has told the output left, opens
    /// again at once; one whose output is still announced is lost until [`Placement::left`].
    fn closed(&mut self, surface: S, outputs: impl Iterator<Item = u32>) -> AfterClose<S> {
        if self.hearth == Some(surface) {
            self.hearth = None;
            return AfterClose::Nothing;
        }
        if self.card != Some(surface) {
            return AfterClose::Nothing;
        }
        self.card = None;
        let remaining: Vec<u32> = outputs.collect();
        if self
            .output
            .is_some_and(|output| remaining.contains(&output))
        {
            self.lost = true;
            return AfterClose::Nothing;
        }
        self.reopen(remaining.into_iter())
    }

    /// `output` left, with `outputs` still announced: a card lost on it opens again.
    fn left(&mut self, output: u32, outputs: impl Iterator<Item = u32>) -> AfterClose<S> {
        if !self.lost || self.output != Some(output) {
            return AfterClose::Nothing;
        }
        self.reopen(outputs)
    }

    /// The card again on the first of `outputs`, or on the next output announced.
    fn reopen(&mut self, mut outputs: impl Iterator<Item = u32>) -> AfterClose<S> {
        self.lost = false;
        self.output = outputs.next();
        AfterClose::Reopen {
            hearth: self.hearth.take(),
            on: self.output,
        }
    }
}

/// The greeter: its surfaces, the sign-in under way and what the card shows.
pub struct Greeter {
    accounts: Vec<Account>,
    /// The names type-ahead reads: each account's, then "Other user".
    names: Vec<String>,
    checked: Checked,
    variant: Variant,
    icons: IconTheme,
    runtime: Handle,
    screen: Screen,
    messages: Receiver<ToScreen>,
    /// The hearth decoded, for the light and the dark variant.
    hearths: [Option<Image>; 2],
    placed: Placement<SurfaceId>,
    menu: Option<Menu>,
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
    turn: Turn,
    notices: Notices,
    /// Where the answer to PAM's open question goes, while one is open.
    pending: Option<oneshot::Sender<Zeroizing<String>>>,
    status: Option<String>,
    error: Option<String>,
    seal: Result<State, ReadError>,
}

impl Greeter {
    /// A greeter for `accounts`, offering `sessions`, whose conversations and timers run on
    /// `runtime` and reach the screen through `screen` and `messages`. The default card is the
    /// first: the first key pressed is the first character of its password. Without a list,
    /// "Other user"'s.
    pub fn new(
        accounts: Vec<Account>,
        sessions: &'static [Session],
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
            checked: Checked::new(sessions),
            variant: initial_variant(),
            icons: IconTheme::system(ICON_THEME),
            runtime,
            screen,
            messages,
            hearths: [None, None],
            placed: Placement::new(),
            menu: None,
            size: (1280.0, 800.0),
            scale: 1,
            widgets: None,
            failure: None,
            selected,
            on_list: false,
            ask,
            waiting: false,
            turn: Turn::default(),
            notices: Notices::default(),
            pending: None,
            status: None,
            error: None,
            // Until the service answers, nothing backs the badge.
            seal: Err(ReadError::Io(std::io::ErrorKind::NotConnected)),
        }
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

    /// The card on a surface `self.size` large: every widget, then what the card shows. The card
    /// is centred by the island's side margins, which leave it `CARD_WIDTH`; where its widgets
    /// measure wider, the surface would grow past the output, so the card is built again with
    /// the margins narrowed by what overflowed.
    fn build(&mut self) -> Result<Ui, Error> {
        let mut ui = self.build_trimmed(0.0)?;
        let (width, _) = ui.layout();
        let over = width - self.size.0;
        if over > 0.0 {
            ui = self.build_trimmed(over / 2.0)?;
        }
        Ok(ui)
    }

    /// `build`, with each side margin of the card's island `trim` narrower.
    fn build_trimmed(&mut self, trim: f32) -> Result<Ui, Error> {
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
        let clock = centred(&mut ui, Ui::ROOT, Kind::Label(String::new()));
        ui.set_text_style(clock, style(CLOCK, 300));
        clock_ink.push(clock);
        let date = centred(&mut ui, Ui::ROOT, Kind::Label(String::new()));
        ui.set_text_style(date, style(DATE, 500));

        // The card, centred in what the clock and the footer leave: an island takes the rest of
        // its column and centres its children along it.
        let inner = (self.size.0 - 2.0 * ui.theme.margin).max(0.0);
        let side = ((inner - CARD_WIDTH) / 2.0 - ui.theme.island_padding - trim).max(0.0);
        let island = ui.island(Ui::ROOT, true, [24.0, side, 24.0, side]);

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

    /// The field row under `row` for what the card asks now: back, the field, the session menu
    /// where two sessions are offered (SN14, after the field in the focus chain), sign in, and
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
        let session = if self.checked.sessions().len() > 1 {
            let image = self.icon("view-more-symbolic", ICON)?;
            let menu = ui.icon_button(row, &tr("Session"), image, f32::from(ICON), None);
            ui.set_has_popup(menu, true);
            let title = session_title(self.checked.get());
            ui.set_description(menu, Some(&title));
            ui.set_tooltip(menu, Some(&title));
            Some(menu)
        } else {
            None
        };
        let image = self.icon("go-next-symbolic", ICON)?;
        let submit = ui.icon_button(row, &tr("Sign in"), image, f32::from(ICON), None);
        // Ends an open question of PAM's, and with it the sign-in.
        let cancel = ui.add(row, Kind::Button(tr("Cancel")));
        Ok(FieldRow {
            back,
            field,
            secret,
            session,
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
            ui.set_text(w.clock, &now_text(CLOCK_FORMAT));
            ui.set_text(w.date, &now_text(&tr("%A %-d %B")));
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
        ui.set_sensitive(f.back, !self.waiting);
        ui.set_sensitive(f.field, !self.waiting);
        ui.set_sensitive(f.submit, !self.waiting);
        self.show_notices(ui);
        self.show_lines(ui);
        ui.layout();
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
        ui.layout();
    }

    /// The greeter's own lines: its progress, and the failure of a sign-in.
    fn show_lines(&self, ui: &mut Ui) {
        let Some(w) = &self.widgets else {
            return;
        };
        ui.set_text(w.status, self.status.as_deref().unwrap_or_default());
        ui.set_visible(w.status, self.status.is_some());
        let error = self.error.as_deref().unwrap_or_default();
        ui.set_text(w.error, error);
        ui.set_text(w.error_text, error);
        ui.set_visible(w.error, self.error.is_some());
        ui.layout();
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
        self.notices.close_question();
        self.ask = match self.selected.and_then(|index| self.accounts.get(index)) {
            Some(account) => Ask::Password(password_name(account)),
            None => Ask::UserName,
        };
        self.rebuild_fields(ui);
    }

    /// Nothing can be typed while greetd has the turn.
    fn wait(&mut self, ui: &mut Ui) {
        self.waiting = true;
        self.notices.close_question();
        self.show_card(ui);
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
        self.notices.ask();
        self.ask = Ask::Question(athanor_unit::text::lines(&text, TEXT_CHARS), secret);
        self.rebuild_fields(ui);
    }

    /// Signs in, or answers the question PAM has open.
    fn sign_in(&mut self, ui: &mut Ui) {
        let Some(w) = &self.widgets else {
            return;
        };
        let (field, secret) = (w.fields.field, w.fields.secret);
        if self.waiting {
            return;
        }
        // A question of PAM's is open: this is its answer, not a new sign-in.
        if let Some(reply) = self.pending.take() {
            let answer = if secret {
                take_password(ui, field)
            } else {
                let text = Zeroizing::new(ui.field_text(field).unwrap_or_default());
                ui.set_field_text(field, "");
                text
            };
            self.wait(ui);
            if reply.send(answer).is_err() {
                tracing::warn!("the sign-in ended before its question was answered");
            }
            return;
        }
        let account = self.selected.and_then(|index| self.accounts.get(index));
        let other = account.is_none();
        let username = match account {
            Some(account) => account.user.clone(),
            None => ui.field_text(field).unwrap_or_default(),
        };
        if other && !typed_name_is_valid(&username) {
            ui.set_field_text(field, "");
            self.error = Some(tr(
                "Enter a user name of at most 256 bytes, without control characters.",
            ));
            self.show_lines(ui);
            self.announce_error(ui);
            return;
        }
        // The previous sign-in is still closing its session: never two at once.
        let Some(attempt) = self.turn.begin() else {
            return;
        };
        // "Other user" has typed no password yet: PAM asks for it in its own words.
        let secret = (!other).then(|| take_password(ui, field));
        if other {
            ui.set_field_text(field, "");
        }
        self.notices.start();
        self.error = None;
        self.status = Some(tr("Signing in…"));
        self.wait(ui);
        let bridge = Bridge::new(attempt, self.screen.clone(), self.checked.clone());
        let screen = self.screen.clone();
        self.runtime.spawn(async move {
            let password = secret.as_ref().map(|secret| secret.as_str());
            let outcome = authenticate_interactive(&username, password, &bridge).await;
            drop(secret);
            screen.send(ToScreen::Ended(attempt, outcome));
        });
    }

    /// Dropping the sender leaves the question unanswered: the conversation tells greetd to
    /// cancel the session, and the card goes back as it was.
    fn cancel(&mut self, ui: &mut Ui) {
        if self.pending.take().is_some() {
            self.wait(ui);
        }
    }

    /// Back to the list: PAM's open question goes unanswered, so the conversation sends
    /// CancelSession, and nothing the left sign-in says next is drawn.
    fn go_back(&mut self, ui: &mut Ui) {
        let Some(w) = &self.widgets else {
            return;
        };
        if w.list.is_none() || self.waiting {
            return;
        }
        let field = w.fields.field;
        let row = w
            .rows
            .get(self.selected.unwrap_or(self.accounts.len()))
            .copied();
        self.pending = None;
        self.turn.leave();
        ui.set_field_text(field, "");
        self.on_list = true;
        self.show_card(ui);
        if let Some(row) = row {
            ui.select_row(row);
            ui.set_focus(Some(row));
        }
        ui.layout();
    }

    fn announce_error(&self, ui: &mut Ui) {
        if let Some(error) = &self.error {
            ui.announce(error, Priority::Assertive);
        }
    }

    /// What the worker sent since the last turn.
    fn receive(&mut self, shell: &mut Shell, card: SurfaceId) {
        while let Ok(message) = self.messages.try_recv() {
            let Some(ui) = shell.ui_mut(card) else {
                return;
            };
            match message {
                ToScreen::Progress(attempt, text) if self.turn.owns(attempt) => {
                    self.status = Some(athanor_unit::text::line(&text, TEXT_CHARS));
                    self.show_lines(ui);
                }
                ToScreen::Info(attempt, text) if self.turn.owns(attempt) => {
                    self.notices.info.push(text);
                    self.show_notices(ui);
                }
                ToScreen::Error(attempt, text) if self.turn.owns(attempt) => {
                    self.notices.error.push(text);
                    self.show_notices(ui);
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
                        continue;
                    }
                    match outcome {
                        Ok(Outcome::SignedIn) => return shell.quit(),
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
                            self.error =
                                Some(tr_with("Sign-in failed: {reason}", "reason", &reason));
                            self.show_lines(ui);
                            self.announce_error(ui);
                        }
                    }
                }
                ToScreen::Tick => self.show_clock(ui),
                ToScreen::Seal(read) => {
                    self.seal = *read;
                    if let Err(error) = self.show_seal(ui) {
                        self.failure.get_or_insert(error);
                    }
                }
            }
            ui.layout();
        }
    }

    /// The session menu (doc_session.md, SN14): its entries as a radio group, the checked one
    /// checked, cosmic-comp's with its one line.
    fn open_menu(&mut self, shell: &mut Shell, card: SurfaceId, anchor: WidgetId) {
        let mut ui = Ui::new("", theme(self.variant), crate::i18n::is_rtl());
        let menu = ui.add(Ui::ROOT, Kind::Menu);
        let checked = self.checked.get();
        let entries = self
            .checked
            .sessions()
            .iter()
            .map(|&session| {
                let entry = ui.menu_radio(menu, &session_title(session), session == checked);
                if let Some(line) = session_line(session) {
                    ui.set_description(entry, Some(&line));
                }
                (entry, session)
            })
            .collect();
        ui.layout();
        match shell.open_popup(card, anchor, ui, Side::Bottom) {
            Ok(popup) => self.menu = Some(Menu { popup, entries }),
            Err(error) => tracing::warn!(%error, "the session menu cannot open"),
        }
    }

    /// `entry` of the session menu was chosen: it is the one checked, and the others are not.
    /// The choice goes to `checked` and nowhere else (SN14).
    fn choose(&mut self, shell: &mut Shell, entry: WidgetId) {
        let Some(menu) = &self.menu else {
            return;
        };
        let Some(&(_, session)) = menu.entries.iter().find(|(id, _)| *id == entry) else {
            return;
        };
        self.checked.set(session);
        if let Some(ui) = shell.ui_mut(menu.popup) {
            for &(id, other) in &menu.entries {
                ui.set_active(id, other == session);
            }
        }
        let title = session_title(session);
        let button = self.widgets.as_ref().and_then(|w| w.fields.session);
        if let (Some(ui), Some(button)) = (self.placed.card.and_then(|c| shell.ui_mut(c)), button) {
            ui.set_description(button, Some(&title));
            ui.set_tooltip(button, Some(&title));
        }
    }

    /// The variant with high contrast `on`: the card's colours, and the hearth's.
    fn contrast(&mut self, shell: &mut Shell, on: bool) {
        self.variant = self.variant.with_high_contrast(on);
        if let Some(ui) = self.placed.card.and_then(|card| shell.ui_mut(card)) {
            ui.theme = theme(self.variant);
            self.paint(ui);
            ui.layout();
        }
        if let Some(hearth) = self.placed.hearth {
            let picture = self.hearth_picture();
            if let Some(ui) = shell.ui_mut(hearth) {
                *ui = hearth_ui(self.variant, picture.as_ref());
            }
        }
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

    fn power(&self, which: Power) {
        self.runtime.spawn(async move {
            let result = async {
                let connection = zbus::Connection::system().await?;
                let proxy = crate::power::LogindProxy::new(&connection).await?;
                match which {
                    Power::Suspend => proxy.suspend(true).await,
                    Power::Restart => proxy.reboot(true).await,
                    Power::ShutDown => proxy.power_off(true).await,
                }
            }
            .await;
            if let Err(err) = result {
                tracing::error!(error = %err, "logind refused the power request");
            }
        });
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
    /// The card on the first output announced, or on the next one once the card's output left
    /// with no other announced (`Placement`); the others show what the compositor shows.
    fn output(&mut self, output: &OutputInfo) -> Option<(Ui, LayerOptions)> {
        if !self.placed.ask(output.id) {
            return None;
        }
        (self.size, self.scale) = measure(output);
        match self.build() {
            Ok(ui) => Some((ui, card_options())),
            Err(error) => {
                self.failure.get_or_insert(error);
                None
            }
        }
    }

    /// An output left: a card lost on it, closed while it was still announced, opens again on
    /// an output still announced, or on the next one (`Placement::left`).
    fn output_left(&mut self, shell: &mut Shell, output: &OutputInfo) {
        let after = self
            .placed
            .left(output.id, shell.outputs().map(|output| output.id));
        self.reopen(shell, after);
    }

    /// The card opened, or its output changed: the hearth opens under it, and the card is laid
    /// out again for another size, where an open question goes unanswered, which cancels it.
    fn output_changed(&mut self, shell: &mut Shell, surface: SurfaceId, output: &OutputInfo) {
        if !self.placed.opened(surface, output.id) {
            return;
        }
        if self.placed.hearth.is_none() {
            let picture = self.hearth_picture();
            let ui = hearth_ui(self.variant, picture.as_ref());
            match shell.open_layer(ui, hearth_options(), output.name.as_deref()) {
                Ok(hearth) => {
                    self.placed.hearth = Some(hearth);
                    // A picture, not a control: the screen reader reads the card alone.
                    if let Err(error) = shell.set_accessible(hearth, false) {
                        tracing::warn!(%error, "the hearth stays in the accessibility tree");
                    }
                }
                Err(error) => tracing::warn!(%error, "the hearth cannot open"),
            }
        }
        let measured = measure(output);
        if measured != (self.size, self.scale) {
            (self.size, self.scale) = measured;
            if self.pending.take().is_some() {
                self.waiting = true;
            }
            match self.build() {
                Ok(ui) => {
                    if let Some(card) = shell.ui_mut(surface) {
                        *card = ui;
                    }
                }
                Err(error) => return shell.fail(error),
            }
        }
        let layout = shell.keyboard_layout();
        if let Some(ui) = shell.ui_mut(surface) {
            self.layout_chip(ui, layout);
        }
    }

    fn layout_changed(&mut self, shell: &mut Shell) {
        let layout = shell.keyboard_layout();
        if let Some(ui) = self.placed.card.and_then(|card| shell.ui_mut(card)) {
            self.layout_chip(ui, layout);
        }
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if self.menu.as_ref().is_some_and(|menu| menu.popup == surface) {
            if let Event::Toggled(entry) = event {
                self.choose(shell, entry);
            }
            return;
        }
        if Some(surface) != self.placed.card {
            return;
        }
        let Some(w) = &self.widgets else {
            return;
        };
        let f = &w.fields;
        let (back, field, session, submit, cancel) =
            (f.back, f.field, f.session, f.submit, f.cancel);
        let (contrast, suspend, restart, shutdown) = (w.contrast, w.suspend, w.restart, w.shutdown);
        let row_index = |row| w.rows.iter().position(|&r| r == row);
        let chosen = match &event {
            Event::Selected(row) => row_index(*row),
            _ => None,
        };
        match event {
            Event::Clicked(id) if Some(id) == session => return self.open_menu(shell, surface, id),
            Event::Clicked(id) if id == suspend => return self.power(Power::Suspend),
            Event::Clicked(id) if id == restart => return self.power(Power::Restart),
            Event::Clicked(id) if id == shutdown => return self.power(Power::ShutDown),
            Event::Toggled(id) if id == contrast => {
                let on = shell.ui(surface).is_some_and(|ui| ui.is_active(contrast));
                return self.contrast(shell, on);
            }
            _ => {}
        }
        let Some(ui) = shell.ui_mut(surface) else {
            return;
        };
        match event {
            Event::Clicked(id) if id == back => self.go_back(ui),
            Event::Clicked(id) if id == submit => self.sign_in(ui),
            Event::Clicked(id) if id == cancel => self.cancel(ui),
            Event::Activated(id) if id == field => self.sign_in(ui),
            // A row chosen with the pointer opens its card; the keys are `list_key`'s.
            Event::Selected(_) => {
                if let Some(at) = chosen {
                    let index = (at < self.accounts.len()).then_some(at);
                    self.open(ui, index);
                }
            }
            // Typing hides the greeter's own lines; PAM's stay until the next sign-in starts.
            Event::Edited(id) if id == field && (self.status.is_some() || self.error.is_some()) => {
                self.status = None;
                self.error = None;
                self.show_lines(ui);
            }
            _ => {}
        }
    }

    /// Escape goes back to the list from a card; without a list it cancels an open question,
    /// as the button does. The list takes its own keys.
    fn key(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        key: &Key,
        modifiers: KeyModifiers,
    ) -> bool {
        if Some(surface) != self.placed.card {
            return false;
        }
        let Some(ui) = shell.ui_mut(surface) else {
            return false;
        };
        if self.on_list {
            return self.list_key(ui, key, modifiers);
        }
        if *key != Key::Escape {
            return false;
        }
        let listed = self.widgets.as_ref().is_some_and(|w| w.list.is_some());
        if listed && !self.waiting {
            self.go_back(ui);
            true
        } else if self.notices.cancellable {
            self.cancel(ui);
            true
        } else {
            false
        }
    }

    fn turn(&mut self, shell: &mut Shell) {
        if let Some(failure) = self.failure.take() {
            return shell.fail(failure);
        }
        if let Some(card) = self.placed.card {
            self.receive(shell, card);
        }
        if let Some(failure) = self.failure.take() {
            shell.fail(failure);
        }
    }

    /// A popup or a layer closed. Once the card's output has left, the card opens again on an
    /// output still announced, or on the next one (`Placement::closed`).
    fn closed(&mut self, shell: &mut Shell, surface: SurfaceId) {
        if self.menu.as_ref().is_some_and(|menu| menu.popup == surface) {
            self.menu = None;
        }
        let after = self
            .placed
            .closed(surface, shell.outputs().map(|output| output.id));
        self.reopen(shell, after);
    }
}

impl Greeter {
    /// The card again, after its output left: on the output `on`, or on the next announced.
    fn reopen(&mut self, shell: &mut Shell, after: AfterClose<SurfaceId>) {
        let AfterClose::Reopen { hearth, on } = after else {
            return;
        };
        if let Some(hearth) = hearth {
            shell.close(hearth);
        }
        self.menu = None;
        // An open question goes unanswered, which cancels it, as when the card is laid out again.
        if self.pending.take().is_some() {
            self.waiting = true;
        }
        let Some(output) = on.and_then(|id| shell.outputs().find(|o| o.id == id).cloned()) else {
            return;
        };
        (self.size, self.scale) = measure(&output);
        match self.build() {
            // Sal tells the application nothing of the output of a surface open_layer opened:
            // the card is placed here, and a later change of this output's mode or scale is
            // not followed until the greeter starts again.
            Ok(ui) => match shell.open_layer(ui, card_options(), output.name.as_deref()) {
                Ok(card) => self.output_changed(shell, card, &output),
                Err(error) => shell.fail(error),
            },
            Err(error) => shell.fail(error),
        }
    }
}

/// Runs the greeter for `accounts`, offering `sessions`, until a sign-in succeeds: Sal's loop
/// on this thread, the conversations and the timers on `runtime`. It ends with an error when
/// the compositor offers no layer shell (doc_shell.md, SH4: the greeter is a layer surface or
/// nothing), which replaces the GTK greeter's layer guard.
pub fn run(
    accounts: Vec<Account>,
    sessions: &'static [Session],
    runtime: Handle,
) -> Result<(), Error> {
    let (ping, source) = calloop::ping::make_ping()?;
    let (sender, messages) = std::sync::mpsc::channel();
    let greeter = Greeter::new(
        accounts,
        sessions,
        runtime,
        Screen::new(sender, ping),
        messages,
    );
    greeter.start_timers();
    athanor_sal::run_with(greeter, source)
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

/// The password field's accessible name on `account`'s card.
fn password_name(account: &Account) -> String {
    let name = athanor_unit::text::line(&account.full_name, TEXT_CHARS);
    tr_with("Password for {name}", "name", &name)
}

/// A session's entry in the menu.
fn session_title(session: Session) -> String {
    match session {
        Session::Own => tr("Athanor"),
        Session::CosmicComp => tr("Athanor on cosmic-comp"),
    }
}

/// cosmic-comp's entry names, in one line, what it has that the default lacks yet.
fn session_line(session: Session) -> Option<String> {
    match session {
        Session::Own => None,
        Session::CosmicComp => Some(tr("Workspace overview and Alt+Tab")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A greeter listing one account, offering `sessions`, with no compositor.
    fn greeter(
        sessions: &'static [Session],
    ) -> (Greeter, tokio::runtime::Runtime, calloop::ping::PingSource) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let (ping, source) = calloop::ping::make_ping().expect("a ping");
        let (sender, messages) = std::sync::mpsc::channel();
        let accounts = vec![Account {
            user: "rig".into(),
            full_name: "Rig".into(),
            shows_user: false,
        }];
        let screen = Screen::new(sender, ping);
        let greeter = Greeter::new(
            accounts,
            sessions,
            runtime.handle().clone(),
            screen,
            messages,
        );
        (greeter, runtime, source)
    }

    /// The card on output 1 (surface 10) over its hearth (11).
    fn placed_on_one() -> Placement<u32> {
        let mut placed = Placement::new();
        assert!(placed.ask(1), "the first output announced takes the card");
        assert!(!placed.ask(2), "one card");
        assert!(placed.opened(10, 1));
        placed.hearth = Some(11);
        placed
    }

    #[test]
    fn a_card_closed_before_its_output_leaves_moves_to_the_output_still_there() {
        // Sulphur's order: the layers close, then the output's global goes, then Sal loses
        // what was still on it.
        let mut placed = placed_on_one();
        assert_eq!(placed.closed(10, [1, 2].into_iter()), AfterClose::Nothing);
        assert_eq!(
            placed.left(2, [1].into_iter()),
            AfterClose::Nothing,
            "another output"
        );
        assert_eq!(
            placed.left(1, [2].into_iter()),
            AfterClose::Reopen {
                hearth: Some(11),
                on: Some(2)
            }
        );
        assert_eq!(placed.closed(11, [2].into_iter()), AfterClose::Nothing);
        assert_eq!(placed.left(1, [2].into_iter()), AfterClose::Nothing, "once");
        assert!(placed.opened(20, 2), "the card opened again on 2");
        assert!(!placed.ask(3), "output 3 announced: the card stays on 2");
    }

    #[test]
    fn a_card_closed_before_its_only_output_leaves_opens_on_the_next_one_announced() {
        let mut placed = placed_on_one();
        assert_eq!(placed.closed(10, [1].into_iter()), AfterClose::Nothing);
        assert!(!placed.ask(4), "not before its output has left");
        assert_eq!(
            placed.left(1, std::iter::empty()),
            AfterClose::Reopen {
                hearth: Some(11),
                on: None
            }
        );
        assert!(placed.ask(4), "the output plugged in again takes the card");
        assert!(placed.opened(30, 4));
        assert_eq!(placed.card, Some(30));
    }

    #[test]
    fn a_card_closed_before_its_output_leaves_opens_on_one_that_takes_its_name() {
        // The compositor gives the output plugged in again the global name of the one that
        // left, within one batch: the name alone would say the card's output never left.
        let mut placed = placed_on_one();
        assert_eq!(placed.closed(10, [1].into_iter()), AfterClose::Nothing);
        assert_eq!(
            placed.left(1, std::iter::empty()),
            AfterClose::Reopen {
                hearth: Some(11),
                on: None
            }
        );
        assert!(placed.ask(1), "the new output 1 takes the card");
        assert!(placed.opened(40, 1));
        assert_eq!(placed.card, Some(40));
    }

    #[test]
    fn a_card_closed_after_its_output_left_moves_at_once() {
        // The output's global goes first, as Sal's output_destroyed tells it, and the card
        // closes with it.
        let mut placed = placed_on_one();
        assert_eq!(
            placed.left(1, [2, 3].into_iter()),
            AfterClose::Nothing,
            "not lost yet"
        );
        assert_eq!(
            placed.closed(10, [2, 3].into_iter()),
            AfterClose::Reopen {
                hearth: Some(11),
                on: Some(2)
            }
        );
        assert!(placed.opened(20, 2), "the card opened again on 2");
        assert!(!placed.ask(1), "output 1 back: the card stays on 2");
    }

    #[test]
    fn a_card_the_compositor_closed_on_an_output_still_there_waits_for_it_to_leave() {
        let mut placed = placed_on_one();
        assert_eq!(placed.closed(10, [1, 2].into_iter()), AfterClose::Nothing);
        assert_eq!(placed.left(2, [1].into_iter()), AfterClose::Nothing);
        assert!(!placed.ask(3), "it would refuse it again");
        assert_eq!(placed.card, None);
        assert_eq!(
            placed.left(1, [3].into_iter()),
            AfterClose::Reopen {
                hearth: Some(11),
                on: Some(3)
            },
            "output 1 left at last"
        );
    }

    #[test]
    fn the_session_menu_follows_the_field_only_where_two_sessions_are_offered() {
        let (mut two, _runtime, _ping) = greeter(&[Session::Own, Session::CosmicComp]);
        let mut ui = two.build().expect("the card");
        let fields = &two.widgets.as_ref().expect("the widgets").fields;
        let menu = fields
            .session
            .expect("a menu where two sessions are offered");
        assert_eq!(
            ui.focus(),
            Some(fields.field),
            "the default card's field has the focus"
        );
        assert!(ui.password_text(fields.field).is_some(), "a password field");
        ui.key(Key::Tab);
        assert_eq!(ui.focus(), Some(menu), "the menu follows the field (SN14)");
        assert!(ui.has_popup(menu), "a menu button");
        assert_eq!(
            ui.description(menu),
            Some("Athanor"),
            "the first entry is checked at start"
        );

        let (mut one, _one_runtime, _one_ping) = greeter(&[Session::CosmicComp]);
        let _ui = one.build().expect("the card");
        let fields = &one.widgets.as_ref().expect("the widgets").fields;
        assert_eq!(fields.session, None, "no menu where one session is offered");
    }

    #[test]
    fn the_menu_names_each_session_and_the_line_of_cosmic_comps() {
        assert_eq!(session_title(Session::Own), "Athanor");
        assert_eq!(session_title(Session::CosmicComp), "Athanor on cosmic-comp");
        assert_eq!(session_line(Session::Own), None);
        assert_eq!(
            session_line(Session::CosmicComp).as_deref(),
            Some("Workspace overview and Alt+Tab")
        );
    }
}
