//! The appearance preferences (doc_visual_language.md, VL4): where they are read, how a
//! surface follows them, and the one function every writer calls.
//!
//! The store is the GNOME keys `color-scheme`, `accent-color` and `high-contrast`, plus
//! the two keys of `org.athanor.desktop.appearance` GNOME has no key for. A change written
//! by any tool is the user's choice; nothing here keeps a copy that could disagree. The
//! system font's size is read from GNOME's `font-name` and `text-scaling-factor`, the keys
//! GTK reads (VL6); `apply` never writes them.
//!
//! The keys are read from dconf and written through it without GIO (`crate::dconf`, #1877).
//! A schema or a key the system does not have reads as its default and refuses writes.

#[cfg(feature = "dconf")]
use std::cell::{Cell, RefCell};
#[cfg(feature = "dconf")]
use std::io;
#[cfg(feature = "dconf")]
use std::path::PathBuf;
#[cfg(feature = "dconf")]
use std::rc::Rc;

#[cfg(feature = "dconf")]
use calloop::generic::Generic;
#[cfg(feature = "dconf")]
use calloop::{EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory};
#[cfg(feature = "dconf")]
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify, WatchDescriptor};

#[cfg(feature = "dconf")]
use crate::dconf::{Store, Value};
use crate::variant::Variant;

#[cfg(feature = "dconf")]
const INTERFACE: &str = "org.gnome.desktop.interface";
#[cfg(feature = "dconf")]
const A11Y: &str = "org.gnome.desktop.a11y.interface";
#[cfg(feature = "dconf")]
const ATHANOR: &str = "org.athanor.desktop.appearance";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Rgb {
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.red, self.green, self.blue)
    }

    /// `#rrggbb`, and nothing else.
    pub fn from_hex(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('#')?;
        if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
        Some(Self {
            red: channel(0)?,
            green: channel(2)?,
            blue: channel(4)?,
        })
    }
}

/// libadwaita's nine accent presets, the values of `accent-color`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent {
    Blue,
    Teal,
    Green,
    Yellow,
    Orange,
    Red,
    Pink,
    Purple,
    Slate,
}

impl Accent {
    pub const ALL: [Accent; 9] = [
        Accent::Blue,
        Accent::Teal,
        Accent::Green,
        Accent::Yellow,
        Accent::Orange,
        Accent::Red,
        Accent::Pink,
        Accent::Purple,
        Accent::Slate,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Accent::Blue => "blue",
            Accent::Teal => "teal",
            Accent::Green => "green",
            Accent::Yellow => "yellow",
            Accent::Orange => "orange",
            Accent::Red => "red",
            Accent::Pink => "pink",
            Accent::Purple => "purple",
            Accent::Slate => "slate",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|accent| accent.name() == name)
    }

    /// libadwaita's value (`adw-accent-color.c`), the same in both variants.
    pub fn rgb(self) -> Rgb {
        let (red, green, blue) = match self {
            Accent::Blue => (0x35, 0x84, 0xe4),
            Accent::Teal => (0x21, 0x90, 0xa4),
            Accent::Green => (0x3a, 0x94, 0x4a),
            Accent::Yellow => (0xc8, 0x88, 0x00),
            Accent::Orange => (0xed, 0x5b, 0x00),
            Accent::Red => (0xe6, 0x2d, 0x42),
            Accent::Pink => (0xd5, 0x61, 0x99),
            Accent::Purple => (0x91, 0x41, 0xac),
            Accent::Slate => (0x6f, 0x83, 0x96),
        };
        Rgb { red, green, blue }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccentMode {
    Fixed,
    Wallpaper,
}

impl AccentMode {
    pub fn name(self) -> &'static str {
        match self {
            AccentMode::Fixed => "fixed",
            AccentMode::Wallpaper => "wallpaper",
        }
    }
}

/// The user's appearance, as the store holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Appearance {
    pub dark: bool,
    pub high_contrast: bool,
    /// The fixed accent; in the wallpaper mode, the preset nearest the computed colour.
    pub accent: Accent,
    pub accent_mode: AccentMode,
    /// The corrected colour of the wallpaper mode; `None` when the key is empty or not
    /// `#rrggbb`, which leaves the fixed accent in force (VL3).
    pub accent_computed: Option<Rgb>,
    /// GNOME's `enable-animations`: false is reduced motion (VL9). A store without the key
    /// keeps the animations on.
    pub animations: bool,
    /// The size of body text in logical pixels: the size of GNOME's `font-name` at its
    /// `text-scaling-factor`, as GTK sets it (VL6). The toolkit's type scale,
    /// `sal::size`, multiplies it. A store without the keys reads as GTK's own default,
    /// Adwaita Sans 11 at a factor of 1: 14.67 px.
    pub font_size: f32,
}

/// GTK 4.20's `font-name` when the store has none (`gdk/wayland/gdksettings-wayland.c`).
const DEFAULT_FONT: &str = "Adwaita Sans 11";
/// GTK's size in points for a `font-name` that gives none or 0 (`DEFAULT_FONT_SIZE_PT` of
/// `gtk/gtkcssenumvalue.c`).
const DEFAULT_POINTS: f64 = 10.0;

/// The range a system font's size is held to, in logical pixels: a size outside it would make
/// the surfaces unreadable or larger than any output.
const FONT_PX: std::ops::RangeInclusive<f64> = 4.0..=512.0;

/// The size in logical pixels GTK 4.20 gives body text for `font_name`, a Pango font
/// description, at `scaling`, GNOME's `text-scaling-factor`, as
/// `gtk_css_font_size_get_default_px` computes it: a size in points at 96 dots per inch times
/// the factor, one in pixels (`px`) as written. Pango takes the size from the last word, after
/// up to two words of `#features` and `@variations`, and a comma ends the family before it
/// (`pango_font_description_from_string`). A factor that is not a positive number counts as 1,
/// a size that does not parse as GTK's 10 points, and the result is held to [`FONT_PX`]. Returns
/// the size and what was corrected, empty when nothing was; [`warn_once`] logs it.
fn font_px(font_name: &str, scaling: f64) -> (f32, String) {
    let mut problems = Vec::new();
    let scaling = if scaling.is_finite() && scaling > 0.0 {
        scaling
    } else {
        problems.push(format!(
            "text-scaling-factor {scaling} is not a positive number: 1 is used"
        ));
        1.0
    };
    let mut words = font_name.split_ascii_whitespace().rev().peekable();
    for _ in 0..2 {
        words.next_if(|word| word.starts_with(['#', '@']));
    }
    let word = words
        .next()
        .and_then(|word| word.rsplit(',').next())
        .unwrap_or("");
    let (number, pixels) = match word.strip_suffix("px") {
        Some(number) => (number, true),
        None => (word, false),
    };
    let px = match number.parse::<f64>() {
        Ok(size) if size.is_finite() && size > 0.0 => {
            if pixels {
                size
            } else {
                size * 96.0 * scaling / 72.0
            }
        }
        size => {
            // A word that is no number is the family's, as Pango reads it, and "0" is GTK's
            // own way of asking for its default: neither is worth a warning.
            if word.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+' | '.'))
                && size != Ok(0.0)
            {
                problems.push(format!(
                    "the size {word:?} of font-name {font_name:?} does not parse: 10 pt is used"
                ));
            }
            DEFAULT_POINTS * 96.0 * scaling / 72.0
        }
    };
    let held = px.clamp(*FONT_PX.start(), *FONT_PX.end());
    if held != px {
        problems.push(format!(
            "font-name {font_name:?} at a factor of {scaling} gives {px} px: {held} px is used"
        ));
    }
    (held as f32, problems.join("; "))
}

/// Logs `problem`, a correction of the system font's size, unless it is the one the last store
/// read made, so that a store read again with the same keys does not log it again; an empty
/// `problem`, a read with nothing to correct, forgets the last one. Returns whether it logged.
#[cfg(feature = "dconf")]
fn warn_once(problem: String) -> bool {
    thread_local! {
        static LAST: Cell<String> = const { Cell::new(String::new()) };
    }
    let last = LAST.take();
    let new = !problem.is_empty() && problem != last;
    if new {
        tracing::warn!("{problem}");
    }
    LAST.set(problem);
    new
}

impl Default for Appearance {
    /// The factory settings: light, purple, fixed (VL4).
    fn default() -> Self {
        Appearance {
            dark: false,
            high_contrast: false,
            accent: Accent::Purple,
            accent_mode: AccentMode::Fixed,
            accent_computed: None,
            animations: true,
            font_size: font_px(DEFAULT_FONT, 1.0).0,
        }
    }
}

/// The three schemas of the store, read from dconf; a missing one reads as its defaults.
#[cfg(feature = "dconf")]
struct Stores {
    store: Store,
}

#[cfg(feature = "dconf")]
impl Stores {
    fn open() -> Stores {
        let store = Store::system();
        for id in [INTERFACE, A11Y, ATHANOR] {
            if store.schema(id).is_none() {
                tracing::warn!(
                    schema = id,
                    "schema not installed: its appearance keys keep their defaults"
                );
            }
        }
        Stores { store }
    }

    fn read(&self) -> Appearance {
        let default = Appearance::default();
        let now = self.store.snapshot();
        let value = |id, key| now.read(&self.store.schema(id)?, key);
        let text = |id, key| match value(id, key)? {
            Value::Text(text) => Some(text),
            _ => None,
        };
        let flag = |id, key| match value(id, key)? {
            Value::Flag(flag) => Some(flag),
            _ => None,
        };
        Appearance {
            dark: text(INTERFACE, "color-scheme").is_some_and(|scheme| scheme == "prefer-dark"),
            high_contrast: flag(A11Y, "high-contrast").unwrap_or(default.high_contrast),
            accent: text(INTERFACE, "accent-color")
                .and_then(|name| Accent::from_name(&name))
                .unwrap_or(default.accent),
            accent_mode: match text(ATHANOR, "accent-mode").as_deref() {
                Some("wallpaper") => AccentMode::Wallpaper,
                _ => AccentMode::Fixed,
            },
            accent_computed: text(ATHANOR, "accent-computed").and_then(|text| Rgb::from_hex(&text)),
            animations: flag(INTERFACE, "enable-animations").unwrap_or(default.animations),
            font_size: {
                let scaling = match value(INTERFACE, "text-scaling-factor") {
                    Some(Value::Number(scaling)) => scaling,
                    _ => 1.0,
                };
                let (size, problem) = font_px(
                    text(INTERFACE, "font-name")
                        .as_deref()
                        .unwrap_or(DEFAULT_FONT),
                    scaling,
                );
                warn_once(problem);
                size
            },
        }
    }
}

impl Appearance {
    /// The user's appearance from the store.
    #[cfg(feature = "dconf")]
    pub fn read() -> Appearance {
        Stores::open().read()
    }

    pub fn variant(&self) -> Variant {
        let base = if self.dark {
            Variant::Dark
        } else {
            Variant::Light
        };
        base.with_high_contrast(self.high_contrast)
    }

    /// The accent the shell shows: the computed colour in the wallpaper mode when there is
    /// one, the preset otherwise.
    pub fn accent_rgb(&self) -> Rgb {
        match (self.accent_mode, self.accent_computed) {
            (AccentMode::Wallpaper, Some(computed)) => computed,
            _ => self.accent.rgb(),
        }
    }

    /// The named colours that replace Calmo's accent, or `None` to keep it: in high
    /// contrast, whose accent the contrast gate has checked. The fill of a control, its ink,
    /// and the foreground accent of lines, rings, indicators and thin fills (#571).
    pub fn accent_css(&self) -> Option<String> {
        let surfaces = if self.dark {
            &SURFACES_DARK
        } else {
            &SURFACES_LIGHT
        };
        let colours = self.accent_colours(surfaces, DARK_INK)?;
        Some(format!(
            "@define-color ath_acc {};\n@define-color ath_acc_ink {};\n@define-color ath_acc_fg {};\n",
            colours.acc.hex(),
            colours.acc_ink.hex(),
            colours.acc_fg.hex()
        ))
    }

    /// The colours that replace a palette's accent, or `None` to keep it, as `accent_css`
    /// derives them for the GTK shell: against `surfaces`, a variant's `surf`, `surf2`, `bar`
    /// and `chip`, with `dark_ink`, the dark variant's `acc_ink`. The toolkit's theme passes
    /// its own (`sal::palette`).
    pub fn accent_colours(&self, surfaces: &[Rgb], dark_ink: Rgb) -> Option<AccentColours> {
        if self.high_contrast {
            return None;
        }
        let acc = fill_on(self.accent_rgb(), dark_ink);
        Some(AccentColours {
            acc,
            acc_ink: on_accent_with(acc, dark_ink),
            acc_fg: foreground(acc, surfaces, self.dark),
        })
    }
}

/// A user's accent in its three roles (#571).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentColours {
    /// The fill of a control.
    pub acc: Rgb,
    /// The text on `acc`.
    pub acc_ink: Rgb,
    /// Lines, rings, indicators and thin fills.
    pub acc_fg: Rgb,
}

/// `SURFACES_LIGHT`, `SURFACES_DARK` and `DARK_INK`, generated from the tokens.
mod generated {
    use super::Rgb;
    include!("../calmo/generated/accent.rs");
}
use generated::{DARK_INK, SURFACES_DARK, SURFACES_LIGHT};

const WHITE: Rgb = Rgb {
    red: 0xff,
    green: 0xff,
    blue: 0xff,
};
/// WCAG 2.x, level AA, normal text.
const MIN_CONTRAST: f64 = 4.5;
/// WCAG 2.1, 1.4.11: lines, rings, indicators and thin fills.
const MIN_FOREGROUND_CONTRAST: f64 = 3.0;
/// The step of the lightness searches, in OKLab lightness.
const LIGHTNESS_STEP: f64 = 0.005;

fn linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(colour: Rgb) -> f64 {
    0.2126 * linear(colour.red) + 0.7152 * linear(colour.green) + 0.0722 * linear(colour.blue)
}

/// sRGB to OKLab (L, a, b), after Björn Ottosson's reference, as `calmo/color.py` computes it.
fn to_oklab(colour: Rgb) -> [f64; 3] {
    let (r, g, b) = (
        linear(colour.red),
        linear(colour.green),
        linear(colour.blue),
    );
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).powf(1.0 / 3.0);
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).powf(1.0 / 3.0);
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).powf(1.0 / 3.0);
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

/// OKLab to sRGB, each channel clipped to the gamut and rounded to 8 bits.
fn from_oklab([lightness, a, b]: [f64; 3]) -> Rgb {
    let l = (lightness + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let m = (lightness - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let s = (lightness - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    let channel = |u: f64| {
        let u = u.clamp(0.0, 1.0);
        let c = if u <= 0.0031308 {
            12.92 * u
        } else {
            1.055 * u.powf(1.0 / 2.4) - 0.055
        };
        // In 0..=255 after the clamp.
        (c * 255.0).round() as u8
    };
    Rgb {
        red: channel(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
        green: channel(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
        blue: channel(-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s),
    }
}

/// The colours `accent` takes with its OKLab lightness moved by one step after another, in
/// `direction` (+1 or -1), the accent itself first; the search covers the whole lightness range.
fn lightness_steps(accent: Rgb, direction: f64) -> impl Iterator<Item = Rgb> {
    let [lightness, a, b] = to_oklab(accent);
    let steps = (1.0 / LIGHTNESS_STEP).round() as u32;
    (0..=steps).map(move |step| {
        from_oklab([
            lightness + direction * f64::from(step) * LIGHTNESS_STEP,
            a,
            b,
        ])
    })
}

/// The accent as a line, a ring, an indicator or a thin fill (#571): `accent` with its OKLab
/// lightness raised in the dark variant and lowered in the light one, in steps, until it reaches
/// 3:1 against every surface. `calmo/color.py` `foreground` is the same rule. White and black
/// reach 3:1 on every Calmo surface, so the search always ends; the extreme is the fallback.
pub fn foreground(accent: Rgb, surfaces: &[Rgb], dark: bool) -> Rgb {
    let direction = if dark { 1.0 } else { -1.0 };
    let reaches = |colour: &Rgb| {
        surfaces
            .iter()
            .all(|surface| contrast(*colour, *surface) >= MIN_FOREGROUND_CONTRAST)
    };
    let mut last = accent;
    for colour in lightness_steps(accent, direction) {
        if reaches(&colour) {
            return colour;
        }
        last = colour;
    }
    last
}

/// The accent as the fill of a control, under its text: the accent itself, unless neither ink
/// reaches AA on it; then its OKLab lightness is lowered in steps until white does. Of the nine
/// presets only red is darkened (maintainer decision, 2026-10-17, #571). `calmo/tokens.py`
/// `fill` is the same rule.
pub fn fill(accent: Rgb) -> Rgb {
    fill_on(accent, DARK_INK)
}

/// `fill`, with `dark_ink` as the dark ink.
fn fill_on(accent: Rgb, dark_ink: Rgb) -> Rgb {
    if contrast(accent, WHITE).max(contrast(accent, dark_ink)) >= MIN_CONTRAST {
        return accent;
    }
    let mut last = accent;
    // The accent itself failed above; its round trip through OKLab is not tried again.
    for colour in lightness_steps(accent, -1.0).skip(1) {
        if contrast(colour, WHITE) >= MIN_CONTRAST {
            return colour;
        }
        last = colour;
    }
    last
}

/// WCAG 2.2's contrast ratio of two opaque colours, from their relative luminance.
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The text colour on `accent`: white when it reaches WCAG AA, otherwise Calmo's dark ink
/// (VL2). The contrast check of VL11, not this function, holds the presets to AA.
pub fn on_accent(accent: Rgb) -> Rgb {
    on_accent_with(accent, DARK_INK)
}

/// `on_accent`, with `dark_ink` as the dark ink.
fn on_accent_with(accent: Rgb, dark_ink: Rgb) -> Rgb {
    if contrast(accent, WHITE) >= MIN_CONTRAST {
        WHITE
    } else {
        dark_ink
    }
}

/// A caller of [`watch`]: the appearance it last saw, and its callback.
#[cfg(feature = "dconf")]
struct Watcher {
    last: Cell<Appearance>,
    on_change: Box<dyn Fn(Appearance)>,
}

#[cfg(feature = "dconf")]
thread_local! {
    /// The callers of [`watch`] on this thread, which a [`Watch`] in its loop calls.
    static WATCHERS: RefCell<Vec<Rc<Watcher>>> = const { RefCell::new(Vec::new()) };
    /// Whether a [`Watch`] was made on this thread, and whether its absence was logged.
    static PAIRING: Cell<(bool, bool)> = const { Cell::new((false, false)) };
}

/// Calls `on_change` with the new appearance each time a change of the store changes it, for
/// the rest of the process, while the thread's event loop runs a [`Watch`]: every surface
/// follows the appearance for its whole life, so nothing has to hold the watch. The thread
/// makes its [`Watch`] first; a call on a thread that has none is logged, once.
#[cfg(feature = "dconf")]
pub fn watch(on_change: impl Fn(Appearance) + 'static) {
    let (made, logged) = PAIRING.get();
    if !made && !logged {
        tracing::warn!(
            "appearance::watch on a thread with no appearance::Watch: a change is not followed \
             until the thread's loop runs one"
        );
        PAIRING.set((false, true));
    }
    let watcher = Rc::new(Watcher {
        last: Cell::new(Appearance::read()),
        on_change: Box::new(on_change),
    });
    WATCHERS.with_borrow_mut(|watchers| watchers.push(watcher));
}

/// Reads the appearance again and calls each watcher it changed for. The list is copied first:
/// a callback may watch too.
#[cfg(feature = "dconf")]
fn changed() {
    let watchers = WATCHERS.with_borrow(Vec::clone);
    if watchers.is_empty() {
        return;
    }
    let appearance = Appearance::read();
    for watcher in watchers {
        if watcher.last.replace(appearance) != appearance {
            (watcher.on_change)(appearance);
        }
    }
}

/// The event source that follows the store for this thread's callers of [`watch`], to insert
/// in the thread's calloop loop (doc_visual_language.md VL4; #1877): an inotify watch on
/// `$XDG_CONFIG_HOME/dconf`, where dconf's service replaces the user's database at each change,
/// and on its parent until the directory exists. A watch that cannot be set up is logged and
/// follows nothing; the appearance read at the start stays.
#[cfg(feature = "dconf")]
pub struct Watch {
    inner: Option<Inner>,
    /// Whether a loop holds it: one dropped before is logged.
    registered: bool,
}

#[cfg(feature = "dconf")]
struct Inner {
    source: Generic<Inotify>,
    dir: PathBuf,
    /// The watch on the directory's parent, which reports the directory's creation.
    parent: Option<WatchDescriptor>,
}

#[cfg(feature = "dconf")]
impl Inner {
    fn new() -> io::Result<Inner> {
        let dir = crate::dconf::user_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home directory"))?;
        let home = dir.parent().unwrap_or(&dir);
        let inotify = Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC)?;
        // A parent the confinement hides still leaves the database's own directory followed.
        let parent = inotify
            .add_watch(
                home,
                AddWatchFlags::IN_CREATE | AddWatchFlags::IN_MOVED_TO | AddWatchFlags::IN_ONLYDIR,
            )
            .inspect_err(|error| {
                tracing::warn!(%error, dir = %home.display(), "a dconf directory made later is not followed")
            })
            .ok();
        let inner = Inner {
            source: Generic::new(inotify, Interest::READ, Mode::Level),
            dir,
            parent,
        };
        inner.follow_dir();
        Ok(inner)
    }

    /// Watches the database's directory, when it exists.
    fn follow_dir(&self) {
        let flags = AddWatchFlags::IN_CLOSE_WRITE
            | AddWatchFlags::IN_MOVED_TO
            | AddWatchFlags::IN_MOVED_FROM
            | AddWatchFlags::IN_CREATE
            | AddWatchFlags::IN_DELETE
            | AddWatchFlags::IN_ONLYDIR;
        match self.source.get_ref().add_watch(&self.dir, flags) {
            Ok(_) | Err(nix::errno::Errno::ENOENT) => {}
            Err(error) => tracing::warn!(
                %error,
                dir = %self.dir.display(),
                "the appearance is not followed; a change applies at the next start"
            ),
        }
    }
}

#[cfg(feature = "dconf")]
impl Watch {
    /// The watch, or one that follows nothing when inotify refuses, logged.
    pub fn new() -> Watch {
        PAIRING.set((true, PAIRING.get().1));
        let inner = Inner::new()
            .inspect_err(|error| {
                tracing::warn!(%error, "the appearance is not followed; a change applies at the next start")
            })
            .ok();
        Watch {
            inner,
            registered: false,
        }
    }
}

#[cfg(feature = "dconf")]
impl Drop for Watch {
    fn drop(&mut self) {
        if !self.registered {
            tracing::warn!("an appearance::Watch was dropped before a loop ran it: its thread follows no change");
        }
    }
}

#[cfg(feature = "dconf")]
impl Default for Watch {
    fn default() -> Watch {
        Watch::new()
    }
}

#[cfg(feature = "dconf")]
impl EventSource for Watch {
    type Event = ();
    type Metadata = ();
    type Ret = ();
    type Error = io::Error;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        _: F,
    ) -> io::Result<PostAction>
    where
        F: FnMut((), &mut ()),
    {
        let Some(inner) = &mut self.inner else {
            return Ok(PostAction::Continue);
        };
        let (mut created, mut seen) = (false, false);
        let parent = inner.parent;
        let action = inner
            .source
            .process_events(readiness, token, |_, inotify| match inotify.read_events() {
                Ok(events) => {
                    for event in events {
                        if Some(event.wd) != parent {
                            seen = true;
                        } else if event.name.as_deref() == Some("dconf".as_ref()) {
                            created = true;
                        }
                    }
                    Ok(PostAction::Continue)
                }
                Err(nix::errno::Errno::EAGAIN) => Ok(PostAction::Continue),
                Err(error) => {
                    tracing::warn!(%error, "the appearance's watch cannot be read; it stops");
                    Ok(PostAction::Disable)
                }
            })?;
        if created {
            // A database written before the directory's watch is caught by the read below.
            inner.follow_dir();
        }
        if created || seen {
            changed();
        }
        Ok(action)
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        if let Some(inner) = &mut self.inner {
            inner.source.register(poll, factory)?;
        }
        self.registered = true;
        // A change between a caller's first read and now, which no event reports.
        changed();
        Ok(())
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        match &mut self.inner {
            Some(inner) => inner.source.reregister(poll, factory),
            None => Ok(()),
        }
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        match &mut self.inner {
            Some(inner) => inner.source.unregister(poll),
            None => Ok(()),
        }
    }
}

/// Applies `change` to the appearance the store holds and writes the result, in VL4's
/// order: the GNOME keys, then `org.athanor.desktop.appearance`, in one change through dconf's
/// service, then the compositor's half
/// through `compositor` (athanor-sulphur-client's `theme::write`, the only code that knows
/// COSMIC and the preference store): the file the own compositor draws the focus outline
/// with and, while COSMIC's applications still read them, COSMIC's keys. The change is applied
/// to the store's values read here, so a key another process changed since the caller last
/// read it is not written back. It runs on any thread, inside no async runtime's task: the
/// write blocks on its own, at most a few seconds with the connection to the bus included
/// (`dconf::Store::write`), and a bus or service that does not answer in time is an error, with
/// nothing written to the compositor. dconf may still apply such a change later: the watch then
/// reports it, and the surfaces follow.
/// An error of the last step is returned, with the GNOME keys already written: the shell
/// reads them and follows, and the compositor keeps the last outline it read. The caller
/// logs the error; nothing is rolled back. What `compositor` logs and does not return, as `theme::write` does for COSMIC's
/// keys alone, leaves the result `Ok`.
#[cfg(feature = "dconf")]
pub fn apply(
    change: impl FnOnce(&mut Appearance),
    compositor: impl FnOnce(&Appearance) -> io::Result<()>,
) -> io::Result<()> {
    let stores = Stores::open();
    let current = stores.read();
    let mut choice = current;
    change(&mut choice);
    let computed = choice.accent_computed.map(Rgb::hex).unwrap_or_default();
    let scheme = if choice.dark {
        "prefer-dark"
    } else {
        "default"
    };
    let text = |text: &str| Value::Text(text.to_owned());
    // Only the keys the choice changes: a value read as its default, such as an accent
    // outside the table, stays as the other tool wrote it.
    let writes = [
        (
            choice.dark != current.dark,
            INTERFACE,
            "color-scheme",
            text(scheme),
        ),
        (
            choice.accent != current.accent,
            INTERFACE,
            "accent-color",
            text(choice.accent.name()),
        ),
        (
            choice.high_contrast != current.high_contrast,
            A11Y,
            "high-contrast",
            Value::Flag(choice.high_contrast),
        ),
        (
            choice.accent_mode != current.accent_mode,
            ATHANOR,
            "accent-mode",
            text(choice.accent_mode.name()),
        ),
        (
            choice.accent_computed != current.accent_computed,
            ATHANOR,
            "accent-computed",
            text(&computed),
        ),
    ];
    // Every key checked before the write, so a missing or locked one changes nothing.
    let now = stores.store.snapshot();
    let mut checked = Vec::new();
    for (changed, id, key, value) in writes {
        if changed {
            let schema = stores.store.schema(id).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("the schema {id} is not installed"),
                )
            })?;
            checked.push((now.check(&schema, key, &value)?, value));
        }
    }
    if !checked.is_empty() {
        stores.store.write(&checked)?;
    }
    compositor(&choice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips_and_rejects_anything_else() {
        let teal = Accent::Teal.rgb();
        assert_eq!(Rgb::from_hex(&teal.hex()), Some(teal));
        assert_eq!(Rgb::from_hex("#9141AC"), Some(Accent::Purple.rgb()));
        for bad in ["", "9141ac", "#9141a", "#9141acff", "#9141ag", "#+141ac"] {
            assert_eq!(Rgb::from_hex(bad), None, "{bad:?}");
        }
    }

    #[test]
    #[cfg(feature = "dconf")]
    fn a_correction_of_the_font_size_is_logged_once_until_the_keys_change() {
        // As `Stores::read` does: the defaults first, then the store's keys.
        let read = |name| {
            let _ = Appearance::default();
            warn_once(font_px(name, 1.0).1)
        };
        assert!(read("Inter 1000000"), "a size held to the range is logged");
        assert!(!read("Inter 1000000"), "the same keys read again are not");
        assert!(!read("Inter 12"), "a valid size is not");
        assert!(read("Inter 1000000"), "the bad size, back, is logged again");
        assert!(read("Inter 0.0001"), "another bad size is logged");
    }

    #[test]
    fn the_font_size_is_gtks_from_the_font_name_and_the_scaling_factor() {
        let px = |name, scaling| (font_px(name, scaling).0 * 1000.0).round() / 1000.0;
        assert_eq!(px("Adwaita Sans 11", 1.0), 14.667, "11 pt at 96 dpi");
        assert_eq!(
            Appearance::default().font_size,
            font_px("Adwaita Sans 11", 1.0).0
        );
        assert_eq!(
            px("Adwaita Sans 11", 1.25),
            18.333,
            "text-scaling-factor scales points"
        );
        assert_eq!(px("Inter Bold Italic 13.5", 1.0), 18.0);
        assert_eq!(px("Cantarell,Sans 12", 1.0), 16.0);
        assert_eq!(
            px("Inter 12 @wght=450 #tnum=1", 1.0),
            16.0,
            "after variations, features"
        );
        assert_eq!(
            px("Inter 12 @wght=450,wdth=100", 1.0),
            16.0,
            "a comma does not end a variation"
        );
        assert_eq!(
            px("Inter 12 #tnum=1,liga=0", 1.0),
            16.0,
            "a comma does not end a feature"
        );
        assert_eq!(px("Inter 15px", 2.0), 15.0, "pixels are not scaled");
        // No size, a size of 0 or a word that is not one: GTK's 10 pt.
        for name in [
            "",
            "Inter",
            "Inter 0",
            "Inter 0px",
            "Inter -3",
            "Inter px",
            "Inter 1e999",
        ] {
            assert_eq!(px(name, 1.0), 13.333, "{name:?}");
        }
        // A factor that is not a positive number counts as 1.
        for scaling in [f64::NAN, f64::INFINITY, 0.0, -2.0] {
            assert_eq!(px("Adwaita Sans 11", scaling), 14.667, "{scaling}");
        }
        // The result is held to 4..=512 px.
        assert_eq!(px("Inter 1000000", 1.0), 512.0);
        assert_eq!(px("Inter 0.0001", 1.0), 4.0);
        assert_eq!(px("Inter 2000px", 1.0), 512.0);
        assert_eq!(px("Adwaita Sans 11", 1e300), 512.0);
    }

    #[test]
    fn accent_names_round_trip() {
        for accent in Accent::ALL {
            assert_eq!(Accent::from_name(accent.name()), Some(accent));
        }
        assert_eq!(Accent::from_name("indigo"), None);
    }

    #[test]
    fn the_factory_appearance_is_light_purple_and_fixed() {
        let factory = Appearance::default();
        assert_eq!(factory.variant(), Variant::Light);
        assert_eq!(factory.accent_rgb().hex(), "#9141ac");
    }

    #[test]
    fn variant_follows_scheme_and_contrast() {
        let dark_hc = Appearance {
            dark: true,
            high_contrast: true,
            ..Appearance::default()
        };
        assert_eq!(dark_hc.variant(), Variant::DarkHc);
    }

    #[test]
    fn the_computed_accent_counts_only_in_the_wallpaper_mode() {
        let computed = Rgb::from_hex("#336699");
        let wallpaper = Appearance {
            accent_mode: AccentMode::Wallpaper,
            accent_computed: computed,
            ..Appearance::default()
        };
        assert_eq!(Some(wallpaper.accent_rgb()), computed);
        let fixed = Appearance {
            accent_computed: computed,
            ..Appearance::default()
        };
        assert_eq!(fixed.accent_rgb(), Accent::Purple.rgb());
        let empty = Appearance {
            accent_mode: AccentMode::Wallpaper,
            ..Appearance::default()
        };
        assert_eq!(empty.accent_rgb(), Accent::Purple.rgb());
    }

    #[test]
    fn accent_css_keeps_calmo_in_high_contrast() {
        let factory = Appearance::default();
        let css = factory.accent_css().unwrap_or_default();
        assert!(css.contains("@define-color ath_acc #9141ac;"), "{css}");
        let high_contrast = Appearance {
            high_contrast: true,
            ..factory
        };
        assert_eq!(high_contrast.accent_css(), None);
    }

    #[test]
    fn the_ink_is_white_only_where_white_reaches_aa() {
        assert_eq!(on_accent(Accent::Purple.rgb()), WHITE);
        // 4.36:1 in white, short of AA.
        assert_eq!(on_accent(Accent::Red.rgb()), DARK_INK);
        assert_eq!(on_accent(Accent::Yellow.rgb()), DARK_INK);
    }

    #[test]
    fn the_accents_are_drawn_as_the_generator_derives_them() {
        let mut presets = 0;
        for &(name, dark, accent, acc, ink, fg) in generated::ACCENTS {
            if let Some(preset) = Accent::from_name(name) {
                assert_eq!(
                    preset.rgb(),
                    accent,
                    "{name}: tokens.toml and Accent::rgb differ"
                );
                presets += 1;
            }
            let surfaces = if dark {
                &SURFACES_DARK
            } else {
                &SURFACES_LIGHT
            };
            assert_eq!(fill(accent), acc, "{name} fill, dark {dark}");
            assert_eq!(on_accent(acc), ink, "{name} ink, dark {dark}");
            assert_eq!(
                foreground(acc, surfaces, dark),
                fg,
                "{name} foreground, dark {dark}"
            );
        }
        assert_eq!(presets, 2 * Accent::ALL.len());
    }

    #[test]
    fn accent_css_names_the_fill_the_ink_and_the_foreground() {
        let dark_purple = Appearance {
            dark: true,
            ..Appearance::default()
        };
        let css = dark_purple.accent_css().unwrap_or_default();
        assert!(css.contains("@define-color ath_acc #9141ac;"), "{css}");
        assert!(css.contains("@define-color ath_acc_ink #ffffff;"), "{css}");
        assert!(css.contains("@define-color ath_acc_fg #a555c1;"), "{css}");
        let red = Appearance {
            accent: Accent::Red,
            ..Appearance::default()
        };
        let css = red.accent_css().unwrap_or_default();
        assert!(css.contains("@define-color ath_acc #e2283f;"), "{css}");
        assert!(css.contains("@define-color ath_acc_ink #ffffff;"), "{css}");
    }

    #[test]
    fn a_computed_accent_reaches_three_to_one_on_every_surface() {
        for hex in ["#202020", "#f0f0f0", "#808000", "#00ffff", "#2a0a3a"] {
            let accent = Rgb::from_hex(hex).unwrap_or(WHITE);
            for (dark, surfaces) in [(false, &SURFACES_LIGHT), (true, &SURFACES_DARK)] {
                let fg = foreground(fill(accent), surfaces, dark);
                for surface in surfaces {
                    assert!(
                        contrast(fg, *surface) >= MIN_FOREGROUND_CONTRAST,
                        "{hex} dark {dark}"
                    );
                }
            }
        }
    }
}
