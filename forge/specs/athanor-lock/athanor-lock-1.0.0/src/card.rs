//! The widgets of the lock surface that carries the field (doc_lock_and_prompts.md, LP6): the
//! status at the top start edge and the seal at the top end edge, the card with the user's
//! initial and name, the field, the layout's chip, the accessibility menu and the notice, and
//! the power actions at the bottom, laid out as the greeter's screen on Sal lays out its own,
//! so that the trusted surfaces look alike. The other lock surfaces show the time and the date
//! (`screen::lock_ui`).
//!
//! Suspend acts at once; Restart and Power Off ask in place first (LP6). The chip switches to
//! the seat's next layout where the compositor lets the lock switch it, and is a label
//! otherwise. The accessibility menu is drawn in the card, since a lock surface takes no popup.

use athanor_sal::{Align, FieldAidNames, IconTheme, Image, Kind, TextStyle, Ui, WidgetId, Wrap};
use athanor_style::sal::{size, Step};
use athanor_style::variant::Variant;
use athanor_trust_state::Badge;

use crate::account::{one_line, Account, NAME_CHARS};
use crate::aids::{Aid, AIDS};
use athanor_services::network::Reach;
use crate::i18n::{tr, tr_with};
use crate::logind::{Power, Status};
use crate::look;

/// The icon theme the image ships for release 1.0, as the greeter's; the seal is ours, in
/// hicolor, which every theme inherits.
pub const ICON_THEME: &str = "Adwaita";
/// The seal's size, in logical pixels, as the greeter's.
pub(crate) const SEAL_ICON: u16 = 24;
/// The scale the seal is drawn at, whatever the output's: Sal scales it when it draws.
const ICON_SCALE: u16 = 2;
/// The most characters a line of the notice takes, and its most lines: PAM's text can be as
/// long as the helper's line, 4096 bytes, and a lock surface is cut at the edges of its output
/// (`Application::lock_surface`).
pub const NOTICE_CHARS: u32 = 40;
/// The most lines the notice takes.
pub const NOTICE_LINES: u32 = 4;

/// What the lock shows of its user, and how: the account read once, at start; the variant read
/// at start and again at each lock (LP14, amended 2026-12-12).
pub struct Face {
    /// The look the lock is drawn in.
    pub variant: Variant,
    /// The user's account; `None` when its passwd entry could not be read.
    pub account: Option<Account>,
    /// The seal's icon for each badge: Check, Attention, Cross.
    seals: [Option<Image>; 3],
}

impl Face {
    /// The face for `variant` and `account`, with the seal's icon looked up for each badge.
    pub fn new(variant: Variant, account: Option<Account>) -> Face {
        Face {
            variant,
            account,
            seals: seals(variant),
        }
    }

    /// The face in `variant`, its seal's icons drawn again in it: for a variant read anew at a
    /// lock (LP14), and for high contrast switched in the accessibility menu, which restyles the
    /// lock at once (LP6).
    pub fn restyle(&mut self, variant: Variant) {
        self.variant = variant;
        self.seals = seals(variant);
    }

    fn seal(&self, badge: Badge) -> Option<Image> {
        let [check, attention, cross] = &self.seals;
        match badge {
            Badge::Check => check,
            Badge::Attention => attention,
            Badge::Cross => cross,
        }
        .clone()
    }
}

/// The seal's icon for each badge in `variant`: Check, Attention, Cross.
fn seals(variant: Variant) -> [Option<Image>; 3] {
    let icons = IconTheme::system(ICON_THEME);
    let symbolic = look::symbolic(variant);
    [Badge::Check, Badge::Attention, Badge::Cross].map(|badge| {
        let name = seal_icon(badge);
        match icons.symbolic(name, SEAL_ICON, ICON_SCALE, &symbolic) {
            Ok(image) => Some(image),
            // A missing icon is a transparent pixel, logged: the seal keeps its place, and
            // its words say what it backs.
            Err(error) => {
                eprintln!("<4>athanor-lock: the icon {name} is missing: {error}");
                Image::from_rgba8(1, 1, vec![0; 4]).ok()
            }
        }
    })
}

/// The seal's icon for `badge`, as the greeter's.
fn seal_icon(badge: Badge) -> &'static str {
    match badge {
        Badge::Check => "athanor-seal-verified-symbolic",
        Badge::Attention => "athanor-seal-attention-symbolic",
        Badge::Cross => "athanor-seal-blocked-symbolic",
    }
}

/// The seal's words and accessible name for `badge`, as the greeter's: it claims only what the
/// badge backs.
pub fn seal_words(badge: Badge) -> String {
    match badge {
        Badge::Check => tr("System image verified"),
        Badge::Attention => tr("Not verified yet"),
        Badge::Cross => tr("Update refused"),
    }
}

/// The card's widgets on one surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    /// `None` when not even a transparent pixel could be made for its icon.
    pub seal: Option<WidgetId>,
    /// The user's initial, drawn large above the name; `None` as the name is.
    pub initial: Option<WidgetId>,
    /// The user's name; `None` when the passwd entry could not be read.
    pub name: Option<WidgetId>,
    /// The seal's words, shown beside its icon.
    pub seal_words: WidgetId,
    /// The password field: insensitive when built, made sensitive by the screen while a
    /// password can be typed.
    pub field: WidgetId,
    /// The notice under the field.
    pub notice: WidgetId,
    /// The chip naming the active keyboard layout: a button that switches it, or a label where
    /// the compositor does not let the lock switch it.
    pub chip: WidgetId,
    /// The button that opens the accessibility menu.
    pub menu_button: WidgetId,
    /// The accessibility menu, hidden until opened.
    pub menu: WidgetId,
    /// The menu's switches, in the order of [`AIDS`]; `None` for a key the system lacks.
    pub rows: [Option<WidgetId>; 4],
    /// The battery's level, at the top start edge.
    pub battery: WidgetId,
    /// Whether the network is connected, at the top start edge.
    pub network: WidgetId,
    /// The Suspend button.
    pub suspend: WidgetId,
    /// The Restart button.
    pub restart: WidgetId,
    /// The Power Off button.
    pub power_off: WidgetId,
    /// The question shown while a Restart or a Power Off is asked.
    pub question: WidgetId,
    /// The button that confirms the question.
    pub confirm: WidgetId,
    /// The button that drops the question.
    pub cancel: WidgetId,
}

/// What a click on the card asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    /// Do it now: Suspend, or a Restart or a Power Off confirmed.
    Act(Power),
    /// Ask first.
    Ask(Power),
    /// Drop the question.
    Cancel,
    /// The chip: the next layout.
    Chip,
    /// The accessibility menu's button.
    Menu,
}

impl Card {
    /// What a click on `widget` asks, while `asking` is the question shown.
    pub fn click(&self, widget: WidgetId, asking: Option<Power>) -> Option<Click> {
        if widget == self.suspend {
            Some(Click::Act(Power::Suspend))
        } else if widget == self.restart {
            Some(Click::Ask(Power::Restart))
        } else if widget == self.power_off {
            Some(Click::Ask(Power::PowerOff))
        } else if widget == self.confirm {
            asking.map(Click::Act)
        } else if widget == self.cancel {
            Some(Click::Cancel)
        } else if widget == self.chip {
            Some(Click::Chip)
        } else if widget == self.menu_button {
            Some(Click::Menu)
        } else {
            None
        }
    }

    /// The menu's row that `widget` is.
    pub fn row(&self, widget: WidgetId) -> Option<Aid> {
        AIDS.into_iter()
            .zip(self.rows)
            .find_map(|(aid, row)| (row == Some(widget)).then_some(aid))
    }

    /// The menu's switch of `aid`; `None` for a key the system lacks.
    pub fn switch(&self, aid: Aid) -> Option<WidgetId> {
        AIDS.into_iter()
            .zip(self.rows)
            .find_map(|(kept, row)| row.filter(|_| kept == aid))
    }
}

/// What the card shows beside the face.
pub struct Shows<'a> {
    /// The seal's badge.
    pub badge: Badge,
    /// The active layout's name, once the compositor names it.
    pub layout: Option<&'a str>,
    /// Whether the chip switches the layout.
    pub switchable: bool,
    /// The battery and the network.
    pub status: Status,
    /// The menu's rows with their states.
    pub aids: &'a [(Aid, bool)],
}

/// A row's name.
pub fn aid_name(aid: Aid) -> String {
    match aid {
        Aid::ScreenReader => tr("Screen reader"),
        Aid::HighContrast => tr("High contrast"),
        Aid::LargeText => tr("Large text"),
        Aid::Magnifier => tr("Magnifier"),
    }
}

/// A text at the type step `step`.
pub fn style(step: Step) -> TextStyle {
    TextStyle {
        scale: step.scale,
        weight: step.weight,
        ..TextStyle::default()
    }
}

/// An inline centred in `parent`, for widgets side by side.
fn centred_line(ui: &mut Ui, parent: WidgetId) -> WidgetId {
    let line = ui.add(parent, Kind::CenterBox);
    ui.inline(line, [0.0, 0.0]);
    let inner = ui.inline(line, [0.0, 0.0]);
    ui.inline(line, [0.0, 0.0]);
    inner
}

/// `kind` centred across `parent`, between two empty ends.
pub fn centred(ui: &mut Ui, parent: WidgetId, kind: Kind) -> WidgetId {
    let line = ui.add(parent, Kind::CenterBox);
    ui.inline(line, [0.0, 0.0]);
    let id = ui.add(line, kind);
    ui.inline(line, [0.0, 0.0]);
    id
}

/// Adds the card to `ui`: the status into `top_start` and the seal into `top_end`, the inlines
/// at the two ends of the surface's top line, and the card and the power row under what `ui`
/// holds. The field is insensitive.
pub fn add_card(
    ui: &mut Ui,
    (top_start, top_end): (WidgetId, WidgetId),
    face: &Face,
    shows: &Shows,
) -> Card {
    let badge = shows.badge;
    // Labels: the status is read, never a stop of Tab.
    let battery = ui.add(top_start, Kind::Label(String::new()));
    ui.set_text_style(battery, style(size::CAPTION));
    let network = ui.add(top_start, Kind::Label(String::new()));
    ui.set_text_style(network, style(size::CAPTION));
    let seal = face
        .seal(badge)
        .map(|image| ui.image(top_end, image, f32::from(SEAL_ICON), ""));
    let seal_words = ui.add(top_end, Kind::Label(String::new()));
    ui.set_text_style(seal_words, style(size::CAPTION));

    // The island only centres the card along the surface: the theme draws it neither filled nor
    // outlined (`look::theme`), so the card's texts stand on the hearth, as `look`'s contrast
    // test reads them. Across, the card is a column at its own width, centred.
    let island = ui.island(Ui::ROOT, true, [0.0; 4]);
    let column = centred(ui, island, Kind::Column);
    let face_widgets = face.account.as_ref().map(|account| {
        let initial = centred(ui, column, Kind::Label(account.initial.clone()));
        ui.set_text_style(initial, style(size::TITLE_1));
        let name = centred(ui, column, Kind::Label(account.name.clone()));
        ui.set_text_style(name, style(size::TITLE_4));
        (initial, name)
    });
    let (initial, name) = face_widgets.unzip();
    ui.set_field_aid_names(FieldAidNames {
        show: tr("Show Text"),
        hide: tr("Hide Text"),
        caps_lock: tr("Caps Lock is on"),
        show_item: tr("Show Text"),
    });
    let field = ui.trusted_password(column, &tr("Password"));
    ui.set_sensitive(field, false);
    // The chip and the menu's button share a line, and the menu's four rows stand two by two on
    // two lines; the open menu takes the initial's and the power row's room (`show_menu`), so
    // that a small output keeps the rest of the card whole longer (`fit`).
    let line = centred_line(ui, column);
    let chip = if shows.switchable {
        let chip = ui.add(line, Kind::Button(String::new()));
        ui.set_accessible_name(chip, Some(&tr("Change keyboard layout")));
        chip
    } else {
        ui.add(line, Kind::Label(String::new()))
    };
    ui.set_text_style(chip, style(size::CAPTION));
    let menu_button = ui.add(line, Kind::Button(tr("Accessibility")));
    let menu = ui.add(column, Kind::Column);
    let gap = ui.theme.gap;
    ui.set_spacing(menu, Some(gap));
    let lines = [centred_line(ui, menu), centred_line(ui, menu)];
    let mut rows = [None; 4];
    for (aid, active) in shows.aids {
        if let Some(at) = AIDS.iter().position(|kept| kept == aid) {
            if let (Some(row), Some(line)) = (rows.get_mut(at), lines.get(at / 2)) {
                *row = Some(ui.switch(*line, &aid_name(*aid), *active));
            }
        }
    }
    ui.set_visible(menu, false);
    let notice = ui.add(column, Kind::Label(String::new()));
    let mut wrap = Wrap::default();
    wrap.max_width_chars = std::num::NonZeroU32::new(NOTICE_CHARS);
    wrap.lines = std::num::NonZeroU32::new(NOTICE_LINES);
    ui.set_wrap(notice, Some(wrap));

    // At the bottom end, at their own widths, as the greeter's power actions.
    let row = ui.inline(Ui::ROOT, [0.0, 0.0]);
    ui.set_align(row, [Align::End, Align::End]);
    let suspend = ui.add(row, Kind::Button(tr("Suspend")));
    let restart = ui.add(row, Kind::Button(tr("Restart")));
    let power_off = ui.add(row, Kind::Button(tr("Power Off")));
    let question = ui.add(row, Kind::Label(String::new()));
    let confirm = ui.add(row, Kind::Button(String::new()));
    let cancel = ui.add(row, Kind::Button(tr("Cancel")));

    let card = Card {
        initial,
        seal,
        name,
        seal_words,
        field,
        notice,
        chip,
        menu_button,
        menu,
        rows,
        battery,
        network,
        suspend,
        restart,
        power_off,
        question,
        confirm,
        cancel,
    };
    show_seal(ui, &card, face, badge);
    show_power(ui, &card, None);
    show_name(ui, &card, face);
    show_layout(ui, &card, shows.layout);
    show_status(ui, &card, shows.status);
    card
}

/// The widest a line of the card with the name or the layout is, in logical pixels, on an output
/// that is wider or not known yet.
pub const WIDEST: f32 = 640.0;

/// The cells below which the chip never cuts a layout's name: on an output too narrow for them the
/// card's text gets smaller (`fit`), so that who types blind can read the layout.
const CHIP_CELLS: usize = 12;

/// Sets label `id` to `text` on one line in at most `cells.1` cells ([`one_line`]), then halves
/// the cells, down to `cells.0`, while `line`, the label or the line it stands on, measured with
/// the fonts it is drawn with, is wider than the output or [`WIDEST`]: text from the passwd
/// database or the compositor never pushes the rest of the card out, whatever its glyphs.
fn set_fitted(ui: &mut Ui, id: WidgetId, line: WidgetId, text: &str, cells: (usize, usize)) {
    // A configured surface's least size is its output's (`athanor-sal`'s driver), which the
    // layout would report in place of the widgets' own: measure without it, then restore it.
    let least = (ui.min_width, ui.min_height);
    (ui.min_width, ui.min_height) = (0.0, 0.0);
    let output = if least.0 > 0.0 {
        least.0.min(WIDEST)
    } else {
        WIDEST
    };
    let room = output - 2.0 * (ui.theme.margin + ui.theme.island_padding);
    let (least_cells, mut most) = cells;
    loop {
        ui.set_text(id, &one_line(text, most));
        ui.layout();
        if ui.widget(line).rect.w <= room || most <= least_cells {
            break;
        }
        most = (most / 2).max(least_cells);
    }
    (ui.min_width, ui.min_height) = least;
    ui.layout();
}

/// The user's name on one line, as much of it as the output's width takes.
pub fn show_name(ui: &mut Ui, card: &Card, face: &Face) {
    if let (Some(id), Some(account)) = (card.name, &face.account) {
        set_fitted(ui, id, id, &account.name, (1, NAME_CHARS));
    }
}

/// The seal's icon, words and accessible name for `badge`.
pub fn show_seal(ui: &mut Ui, card: &Card, face: &Face, badge: Badge) {
    let words = seal_words(badge);
    if let Some(seal) = card.seal {
        ui.set_image(seal, face.seal(badge));
        ui.set_text(seal, &words);
    }
    ui.set_text(card.seal_words, &words);
}

/// The chip's text: the active layout's name on one line, hidden before the compositor names
/// one. A chip that switches the layout is named for what it does, and the layout's name, not cut
/// to the output, is its description.
pub fn show_layout(ui: &mut Ui, card: &Card, layout: Option<&str>) {
    // Shown first, so that the chip is measured with the rest.
    ui.set_visible(card.chip, layout.is_some());
    let line = ui.widget(card.chip).parent.unwrap_or(card.chip);
    let (name, most) = (layout.unwrap_or_default(), NOTICE_CHARS as usize);
    set_fitted(ui, card.chip, line, name, (CHIP_CELLS, most));
    if matches!(ui.widget(card.chip).kind, Kind::Button(_)) {
        ui.set_description(card.chip, Some(&one_line(name, most)));
    }
}

/// The status: the battery's level and how far the network reaches, connected only with full
/// connectivity, each hidden while its service has not answered, and never more (LP6).
pub fn show_status(ui: &mut Ui, card: &Card, status: Status) {
    ui.set_visible(card.battery, status.battery.is_some());
    let level = status.battery.unwrap_or_default().to_string();
    ui.set_text(card.battery, &tr_with("Battery {level}%", "level", &level));
    ui.set_visible(card.network, status.network.is_some());
    let network = match status.network {
        Some(Reach::Full) => tr("Connected"),
        Some(Reach::Limited) => tr("Limited connection"),
        Some(Reach::Offline) | None => tr("Not connected"),
    };
    ui.set_text(card.network, &network);
}

/// Opens or closes the accessibility menu; open, its first row takes the focus.
pub fn show_menu(ui: &mut Ui, card: &Card, open: bool) {
    ui.set_visible(card.menu, open);
    // The initial, which only adorns the name, and the power row give the open menu their
    // height, so that a small output keeps the rest of the card whole longer (`fit`).
    let initial = card.initial.and_then(|initial| ui.widget(initial).parent);
    for room in initial.into_iter().chain(ui.widget(card.suspend).parent) {
        ui.set_visible(room, !open);
    }
    if let Some(first) = card.rows.iter().flatten().next().filter(|_| open) {
        ui.set_focus(Some(*first));
    }
}

/// The power row: the three actions, or the question of `asking` with its two answers, the
/// focus on Cancel.
pub fn show_power(ui: &mut Ui, card: &Card, asking: Option<Power>) {
    for id in [card.suspend, card.restart, card.power_off] {
        ui.set_visible(id, asking.is_none());
    }
    for id in [card.question, card.confirm, card.cancel] {
        ui.set_visible(id, asking.is_some());
    }
    let (question, answer) = match asking {
        Some(Power::Restart) => (tr("Restart now?"), tr("Restart")),
        Some(Power::PowerOff) => (tr("Power off now?"), tr("Power Off")),
        Some(Power::Suspend) | None => (String::new(), String::new()),
    };
    ui.set_text(card.question, &question);
    ui.set_text(card.confirm, &answer);
    if asking.is_some() {
        ui.set_focus(Some(card.cancel));
    }
}

/// What a refused power action shows in the notice.
pub fn refused(power: Power) -> String {
    match power {
        Power::Suspend => tr("Suspend was refused"),
        Power::Restart => tr("Restart was refused"),
        Power::PowerOff => tr("Power off was refused"),
    }
}
