//! Text on Parley: the shaped layout of a label, and the editable text of a field.

use crate::password::{mask, Secret, MASK};
use crate::widget::Rect;
use parley::fontique::FamilyId;
use parley::setting::{FontFeature, Tag};
use parley::{
    Alignment, AlignmentOptions, BaseDirection, FontContext, FontFeatures, FontWeight,
    GenericFamily, Layout, LayoutContext, OverflowWrap, PlainEditor, StyleProperty,
};
use std::collections::VecDeque;

mod fontconfig;

/// How a widget's text is set: a step of the type scale and OpenType features, as the toolkit's
/// `size.*` and `font.features` tokens give them (athanor-style's `sal` module), set with
/// [`crate::Ui::set_text_style`]. The default is body text: the theme's font size, regular, with
/// the font's own features.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// The size, as a multiple of the theme's `font_size`: a step's `scale`.
    pub scale: f32,
    /// The weight, from 1 to 1000 as CSS's `font-weight`: a step's `weight`.
    pub weight: u16,
    /// The OpenType features turned on, by tag: `*b"tnum"` for figures of one width, so that a
    /// number that changes does not move its neighbours.
    pub features: Vec<[u8; 4]>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            scale: 1.0,
            weight: 400,
            features: Vec::new(),
        }
    }
}

/// Parley's brush type for our layouts: the colour is chosen when drawing, not when shaping.
pub type Brush = [u8; 4];

/// The font database and the shaping scratch space, shared by every widget of a [`crate::Ui`].
pub struct TextContext {
    /// The fonts the system offers.
    pub fonts: FontContext,
    /// The scratch space shaping uses.
    pub layouts: LayoutContext<Brush>,
    /// The scratch space that shapes the characters a trusted password field shows, and nothing
    /// else, on the heap: [`TextContext::forget_shown`] overwrites all of it in place.
    shown: Box<LayoutContext<Brush>>,
    /// The one layout of those characters, shaped into again for every draw, measure and press
    /// while they show, and overwritten with them: its glyphs name the characters through the
    /// font, so no other layout of them is made.
    shown_layout: Box<Layout<Brush>>,
    /// The size and direction `shown` last shaped characters at, while it holds them: until
    /// [`TextContext::forget_shown`].
    shown_at: Option<(f32, bool)>,
    /// The approximate character width of a wrapping label's `max_width_chars`, by font size and
    /// style: each pair is shaped once, for the family set.
    pub(crate) char_widths: Vec<(f32, TextStyle, f32)>,
    /// The Latin font that leads the sans-serif family: see [`TextContext::new`].
    latin: Option<FamilyId>,
    /// The family set ahead of it: see [`TextContext::set_family`].
    family: Option<String>,
}

impl Default for TextContext {
    fn default() -> Self {
        Self::new(FontContext::default())
    }
}

impl TextContext {
    /// A context on `fonts`, whose sans-serif family starts with the font GTK draws Latin text
    /// with. Fontconfig orders sans-serif by the locale's language, so under Arabic or Hebrew it
    /// starts with a font of that script without Latin letters (Noto Sans Arabic, Droid Sans
    /// Hebrew). Parley sizes every line by at least its family's first font, the strut of CSS 2
    /// § 10.8, so a Latin line took that font's ascent, descent and leading. Pango gives a Latin
    /// run the locale's language when that language is written in Latin, and `en` when it is
    /// not, and draws it with the first font of sans-serif sorted for that language that has the
    /// letters: Noto Sans under ar_EG, he_IL and ja_JP on the image, Vazirmatn under fa_IR. That
    /// font now leads. Glyphs from the fonts after it still grow the line, so Arabic text keeps
    /// its own height.
    fn new(mut fonts: FontContext) -> Self {
        let collection = &mut fonts.collection;
        let sorted = fontconfig::sans_serif_for_english();
        let latin = sorted
            .as_deref()
            .and_then(|fonts| fontconfig::first_latin(fonts.iter().map(|(f, l)| (f.as_str(), *l))))
            .and_then(|family| collection.family_id(family));
        // Fontique serves a collection's own generic families before the system's, which follow
        // in fontconfig's order for the locale; without a Latin font that order stays as it is.
        match latin {
            Some(id) => collection.set_generic_families(GenericFamily::SansSerif, [id].into_iter()),
            None => eprintln!(
                "athanor-sal: fontconfig named no sans-serif font for Latin text; lines keep the locale's order"
            ),
        }
        Self {
            fonts,
            layouts: LayoutContext::new(),
            shown: Box::new(LayoutContext::new()),
            shown_layout: Box::default(),
            shown_at: None,
            char_widths: Vec::new(),
            latin,
            family: None,
        }
    }

    /// Puts `family` ahead of the Latin font in the sans-serif family every layout is set in, as
    /// a theme's [`crate::Theme::font_family`]; `None` leaves the Latin font first again. A family
    /// the system lacks is skipped, with a message.
    pub(crate) fn set_family(&mut self, family: Option<&str>) {
        if self.family.as_deref() == family {
            return;
        }
        self.family = family.map(str::to_owned);
        // The character widths were measured in the family before.
        self.char_widths.clear();
        let collection = &mut self.fonts.collection;
        let first = family.and_then(|name| {
            let id = collection.family_id(name);
            if id.is_none() {
                eprintln!(
                    "athanor-sal: no font family {name:?}; text keeps the system's sans-serif"
                );
            }
            id
        });
        let families: Vec<FamilyId> = first.into_iter().chain(self.latin).collect();
        collection.set_generic_families(GenericFamily::SansSerif, families.into_iter());
    }

    /// Shapes one paragraph of `text` in the system's sans-serif font, at `size` times the
    /// style's scale. It reads the way its first letter does; `rtl` is the interface's direction,
    /// for a text without letters and for the edge it is aligned to.
    pub fn layout(&mut self, text: &str, size: f32, rtl: bool, style: &TextStyle) -> Layout<Brush> {
        self.layout_at(text, size, rtl, style, None)
    }

    /// [`TextContext::layout`], its lines broken at `width` logical pixels when it is given and
    /// aligned to the start edge of that width.
    pub(crate) fn layout_at(
        &mut self,
        text: &str,
        size: f32,
        rtl: bool,
        style: &TextStyle,
        width: Option<f32>,
    ) -> Layout<Brush> {
        self.layout_breaking(text, (size, rtl), (style, false), width)
    }

    /// [`TextContext::layout_at`], where with `break_words` a word wider than its line breaks
    /// inside it: see [`crate::Wrap::break_words`].
    pub(crate) fn layout_breaking(
        &mut self,
        text: &str,
        (size, rtl): (f32, bool),
        (style, break_words): (&TextStyle, bool),
        width: Option<f32>,
    ) -> Layout<Brush> {
        shape(
            &mut self.layouts,
            &mut self.fonts,
            text,
            size,
            rtl,
            (style, break_words),
            width,
        )
    }

    /// Shapes the characters a trusted password field shows, at `size`, into their one layout,
    /// in the scratch space that shapes nothing else. Before the first since
    /// [`TextContext::forget_shown`], both are filled as [`TextContext::fill_shown`] does, so
    /// that their buffers already have room for them: a buffer that grew would free the smaller
    /// one, with the characters in it.
    pub(crate) fn layout_shown(&mut self, text: &str, size: f32, rtl: bool) -> &Layout<Brush> {
        if self.shown_at.is_none() {
            self.fill_shown(size, rtl);
        }
        self.shown_at = Some((size, rtl));
        let style = TextStyle::default();
        let layout = &mut *self.shown_layout;
        shape_into(
            &mut self.shown,
            &mut self.fonts,
            layout,
            text,
            size,
            direction(rtl),
            (&style, false),
        );
        finish(layout, rtl, None);
        layout
    }

    /// Overwrites the scratch space and the layout that shaped a trusted field's characters,
    /// once they hide or the field is cleared (doc_lock_and_prompts.md, LP1): the fill of
    /// [`TextContext::fill_shown`] shaped over every buffer the characters filled, then a new
    /// space and a new layout written over the old in place, over what shaping does not reach,
    /// such as the shaper's context around a run. A buffer is freed as it is, so neither step
    /// alone would do.
    pub(crate) fn forget_shown(&mut self) {
        if let Some((size, rtl)) = self.shown_at.take() {
            self.fill_shown(size, rtl);
            *self.shown_layout = Layout::default();
            *self.shown = LayoutContext::new();
        }
    }

    /// Shapes, in the scratch space of the characters shown, as many characters as a field
    /// holds, of the kinds that fill every buffer a field's characters can: a Hebrew letter,
    /// which makes the bidirectional algorithm run, then paired brackets, which it records one
    /// by one. Masks alone leave its record of brackets as it was.
    fn fill_shown(&mut self, size: f32, rtl: bool) {
        let pairs = crate::Ui::FIELD_MAX_CHARS / 2;
        let fill: String = std::iter::once('\u{5D0}')
            .chain("()".chars().cycle().take(pairs * 2))
            .collect();
        let style = TextStyle::default();
        let layout = &mut *self.shown_layout;
        shape_into(
            &mut self.shown,
            &mut self.fonts,
            layout,
            &fill,
            size,
            direction(rtl),
            (&style, false),
        );
        finish(layout, rtl, None);
    }
}

impl Drop for TextContext {
    fn drop(&mut self) {
        self.forget_shown();
    }
}

/// Shapes one paragraph of `text` with `layouts` in the sans-serif font of `fonts`, as
/// [`TextContext::layout_breaking`] describes.
fn shape(
    layouts: &mut LayoutContext<Brush>,
    fonts: &mut FontContext,
    text: &str,
    size: f32,
    rtl: bool,
    style: (&TextStyle, bool),
    width: Option<f32>,
) -> Layout<Brush> {
    let mut layout = Layout::default();
    let direction = base_direction(text, rtl);
    shape_into(layouts, fonts, &mut layout, text, size, direction, style);
    finish(&mut layout, rtl, width);
    layout
}

/// Aligns `layout` to the interface's start edge, the right one with `rtl`, whatever way its text
/// reads, and breaks its lines at `width`, as [`shape`] leaves it.
fn finish(layout: &mut Layout<Brush>, rtl: bool, width: Option<f32>) {
    layout.set_alignment(start_edge(rtl), AlignmentOptions::default());
    layout.break_all_lines(width);
}

/// Shapes `text` as [`shape`] does into `layout`, whose buffers are cleared and filled again in
/// place while they have room: its lines are left to [`finish`].
fn shape_into(
    layouts: &mut LayoutContext<Brush>,
    fonts: &mut FontContext,
    layout: &mut Layout<Brush>,
    text: &str,
    size: f32,
    direction: BaseDirection,
    (style, break_words): (&TextStyle, bool),
) {
    let features: Vec<FontFeature> = style
        .features
        .iter()
        .map(|tag| FontFeature::new(Tag::new(tag), 1))
        .collect();
    let mut builder = layouts.ranged_builder(fonts, text, 1.0, true);
    builder.push_default(GenericFamily::SansSerif);
    builder.push_default(StyleProperty::FontSize(size * style.scale));
    builder.push_default(StyleProperty::FontWeight(FontWeight::new(f32::from(
        style.weight,
    ))));
    builder.push_default(StyleProperty::FontFeatures(FontFeatures::from(
        &features[..],
    )));
    if break_words {
        // Not `BreakWord`, whose narrowest width stays the whole word's: a label asks for it.
        builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
    }
    builder.set_base_direction(direction);
    builder.build_into(layout, text);
}

/// The glyph ids `text` is drawn with in a field, one list for each run it is shaped in, in
/// the order drawn: what a search of memory for text that was drawn looks for, since a font's
/// character map turns them back into the text.
#[doc(hidden)]
pub fn glyph_runs(text: &str) -> Vec<Vec<u32>> {
    let mut cx = TextContext::default();
    let layout = cx.layout(text, 14.0, false, &TextStyle::default());
    let mut runs = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            if let parley::PositionedLayoutItem::GlyphRun(run) = item {
                runs.push(run.positioned_glyphs().map(|g| g.id).collect());
            }
        }
    }
    runs
}

/// The direction `text` reads in, that of its first strong character, as Pango takes it: a letter,
/// or a mark that stands for one; without any, as a number or a password field's masks, the
/// interface's, right to left with `rtl`.
fn base_direction(text: &str, rtl: bool) -> BaseDirection {
    const LEFT_TO_RIGHT_MARK: char = '\u{200E}';
    const RIGHT_TO_LEFT_MARK: char = '\u{200F}';
    let strong =
        |c: &char| c.is_alphabetic() || matches!(*c, LEFT_TO_RIGHT_MARK | RIGHT_TO_LEFT_MARK);
    // The blocks of the right-to-left scripts.
    let right_to_left = |c: char| {
        matches!(c, RIGHT_TO_LEFT_MARK | '\u{590}'..='\u{8FF}' | '\u{FB1D}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}' | '\u{10800}'..='\u{10FFF}' | '\u{1E800}'..='\u{1EFFF}')
    };
    direction(text.chars().find(strong).map_or(rtl, right_to_left))
}

fn direction(rtl: bool) -> BaseDirection {
    if rtl {
        BaseDirection::Rtl
    } else {
        BaseDirection::Ltr
    }
}

/// The edge the interface's lines start from.
fn start_edge(rtl: bool) -> Alignment {
    if rtl {
        Alignment::Right
    } else {
        Alignment::Left
    }
}

/// Whether a field keeps `c` from text that comes from outside the keyboard: no control
/// character, but the newline in a `multiline` one, and neither of Parley's other line breaks,
/// the line and paragraph separators, since `\n` is a text area's only newline.
pub(crate) fn keeps(c: char, multiline: bool) -> bool {
    (!c.is_control() || (multiline && c == '\n')) && !matches!(c, '\u{2028}' | '\u{2029}')
}

/// `text` with only the characters a field [`keeps`], in a buffer overwritten when dropped: it
/// may be a password field's text.
pub(crate) fn printable(text: &str, multiline: bool) -> zeroize::Zeroizing<String> {
    crate::password::kept(text, usize::MAX, |c| keeps(c, multiline))
}

/// Where a key takes a field's caret, or with Shift the end of its selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// A word to the left on screen.
    WordLeft,
    /// A word to the right on screen.
    WordRight,
    /// The start of the line as it is seen.
    LineStart,
    /// The end of the line as it is seen.
    LineEnd,
    /// The start of the whole text.
    TextStart,
    /// The end of the whole text.
    TextEnd,
}

/// What a field held at one moment: its text, and its selection's anchor and focus.
struct Past {
    text: String,
    selection: (usize, usize),
}

/// The edits a field can take back and do again, oldest first.
#[derive(Default)]
struct History {
    undo: VecDeque<Past>,
    redo: Vec<Past>,
    /// Where the last characters typed end: the ones typed there next are taken back with them.
    typing: Option<usize>,
    /// The field as it was when the input method began to compose.
    composed: Option<Past>,
}

/// Whether `text` is one character, as one typed is.
fn one_char(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some() && chars.next().is_none()
}

impl History {
    /// The most edits a field takes back.
    const MOST: usize = 200;
}

/// A text field: Parley's editor, with the input method's preedit kept apart from the committed
/// text until the input method commits it. A single-line field shows one line; a text area
/// wraps its lines at its width and shows a number of them, scrolled to keep the caret in view.
pub struct TextField {
    pub(crate) name: String,
    editor: PlainEditor<Brush>,
    /// The text's size: the editor reports only the one it was made with.
    size: f32,
    /// The lines a text area shows; 1 for a single-line field.
    lines: usize,
    /// How far the text is scrolled, in logical pixels: a text area's from its top, a single
    /// line's from its start edge.
    pub(crate) offset: f32,
    /// The horizontal position moves up and down keep, from the first of them to the next other
    /// change of the caret or the text.
    column: Option<f32>,
    /// Whether the text keeps its newlines, as a text area's does.
    multiline: bool,
    /// A password field's text, while the editor holds one mask for each of its characters
    /// (`crate::password`); none for any other field.
    hidden: Option<Secret>,
    /// Whether this is a trusted password field, which keeps no selection: its selection
    /// commands move the caret only.
    trusted: bool,
    /// Whether the field takes what is typed only, though it shows it: an assistive
    /// technology's SetValue is refused, as a trusted password field's ([`crate::Ui::typed_field`]).
    typed_only: bool,
    /// Whether a trusted password field shows its characters in place of its masks
    /// ([`TextField::set_peek`]).
    peek: bool,
    /// What undo and redo go back to; always empty where [`TextField::past`] gives none.
    history: History,
    /// Whether the interface reads right to left: the text starts from its start edge, and reads
    /// its own way ([`base_direction`]).
    rtl: bool,
    /// The text shown, dimmed, while the field is empty: see [`crate::Ui::set_placeholder`].
    pub(crate) placeholder: String,
}

impl TextField {
    /// A field named `name` for assistive technologies, holding the characters of `text` a field
    /// keeps at `size` logical pixels, in an interface that reads right to left with `rtl`.
    pub fn new(name: &str, text: &str, size: f32, rtl: bool) -> Self {
        let mut editor = PlainEditor::new(size);
        editor.edit_styles().insert(GenericFamily::SansSerif.into());
        editor.set_base_direction(direction(rtl));
        editor.set_alignment(start_edge(rtl));
        editor.set_text(&printable(text, false));
        Self {
            name: name.to_owned(),
            editor,
            size,
            lines: 1,
            offset: 0.0,
            column: None,
            multiline: false,
            hidden: None,
            trusted: false,
            typed_only: false,
            peek: false,
            history: History::default(),
            rtl,
            placeholder: String::new(),
        }
    }

    /// An empty password field named `name` (doc_accessibility.md, AX4): it shows, and gives
    /// out, one mask for each character typed, and keeps the characters apart.
    pub(crate) fn password(name: &str, size: f32, rtl: bool) -> Self {
        let mut field = Self::new(name, "", size, rtl);
        field.hidden = Some(Secret::default());
        field
    }

    /// An empty trusted password field named `name`: a password field that keeps no
    /// selection (doc_lock_and_prompts.md, D36).
    pub(crate) fn trusted_password(name: &str, size: f32, rtl: bool) -> Self {
        let mut field = Self::password(name, size, rtl);
        field.trusted = true;
        field
    }

    /// Whether this is a trusted password field.
    pub fn is_trusted(&self) -> bool {
        self.trusted
    }

    /// An empty field named `name` that shows what is typed and takes no value set through
    /// AT-SPI (doc_lock_and_prompts.md, D40).
    pub(crate) fn typed(name: &str, size: f32, rtl: bool) -> Self {
        let mut field = Self::new(name, "", size, rtl);
        field.typed_only = true;
        field
    }

    /// Whether an assistive technology may set the field's value: not a trusted password
    /// field's, nor a typed field's.
    pub fn takes_assistive_value(&self) -> bool {
        !self.trusted && !self.typed_only
    }

    /// Whether this is a password field.
    pub fn is_password(&self) -> bool {
        self.hidden.is_some()
    }

    /// A password field's text; none for any other field.
    pub(crate) fn password_text(&self) -> Option<&str> {
        self.hidden.as_ref().map(Secret::as_str)
    }

    /// Draws a single-line field's text at `size` logical pixels: the theme's, which can change
    /// after the field is made.
    pub(crate) fn set_size(&mut self, size: f32) {
        if self.size != size {
            self.size = size;
            let styles = self.editor.edit_styles();
            styles.insert(StyleProperty::FontSize(size));
        }
    }

    /// Whether a trusted password field shows its characters ([`TextField::set_peek`]).
    pub fn is_peeking(&self) -> bool {
        self.peek
    }

    /// Shows a trusted password field's characters in place of its masks, or hides them again,
    /// as GTK's PasswordEntry does with its peek icon; whether that changed anything. Only what
    /// is drawn changes: the editor, and through it AT-SPI, the input method and the edit menu,
    /// keeps the masks, and the characters are shaped from the secret into one layout of the
    /// text context, overwritten as they hide ([`TextField::peek_layout`]). Any other field
    /// never shows them.
    pub(crate) fn set_peek(&mut self, on: bool) -> bool {
        let on = on && self.trusted;
        let changed = self.peek != on;
        self.peek = on;
        changed
    }

    /// Hides the characters again once the field is empty: a cleared field starts hidden.
    fn settle_peek(&mut self) {
        if self.password_text().is_some_and(str::is_empty) {
            self.peek = false;
        }
    }

    /// The layout of a trusted field's characters while it shows them, shaped from the secret
    /// each time it is asked for into the one layout of the text context that holds them,
    /// overwritten as they hide ([`TextContext::forget_shown`]); none while it shows its masks,
    /// or holds nothing.
    fn peek_layout<'a>(&self, cx: &'a mut TextContext) -> Option<&'a Layout<Brush>> {
        let shown = self
            .hidden
            .as_ref()
            .filter(|s| self.peek && !s.as_str().is_empty())?;
        let size = self.size;
        Some(cx.layout_shown(shown.as_str(), size, self.rtl))
    }

    /// The byte of the secret the caret stands before: the editor's caret counts masks.
    fn peek_caret_byte(&self) -> usize {
        let shown = self.password_text().unwrap_or_default();
        let caret = self.editor.raw_selection().focus().index();
        let chars = self
            .editor
            .raw_text()
            .get(..caret)
            .map_or(0, |masks| masks.chars().count());
        shown
            .char_indices()
            .nth(chars)
            .map_or(shown.len(), |(byte, _)| byte)
    }

    /// The layout drawn in the field: the characters while a trusted field shows them
    /// ([`TextField::set_peek`]), borrowed, never copied; else a copy of the editor's text, its
    /// masks for a password field.
    pub(crate) fn drawn_layout<'a>(
        &mut self,
        cx: &'a mut TextContext,
    ) -> std::borrow::Cow<'a, Layout<Brush>> {
        if self.is_peeking() && self.password_text().is_some_and(|s| !s.is_empty()) {
            let size = self.size;
            let shown = self.password_text().unwrap_or_default();
            return std::borrow::Cow::Borrowed(cx.layout_shown(shown, size, self.rtl));
        }
        std::borrow::Cow::Owned(self.layout(cx).clone())
    }

    /// Applies `edit` to a password field's masks, given one mask for each character of `text`
    /// the field keeps, and the same change to its hidden text: the characters inserted end at
    /// the caret, where every edit of a single-line field leaves it. A change the masks and the
    /// hidden text cannot agree on empties both.
    fn edit_password(
        &mut self,
        cx: &mut TextContext,
        text: &str,
        edit: impl FnOnce(&mut parley::PlainEditorDriver<'_, Brush>, &str),
    ) {
        let kept = printable(text, false);
        let inserted = kept.chars().count();
        let before = self.editor.text().chars().count();
        edit(&mut self.driver(cx), &mask(inserted));
        let after = self.editor.text().chars().count();
        let caret = self.editor.raw_selection().focus().index() / MASK.len_utf8();
        let Some(hidden) = self.hidden.as_mut() else {
            return;
        };
        let start = caret.checked_sub(inserted);
        let removed = (before + inserted).checked_sub(after);
        let agreed = match (start, removed) {
            (Some(start), Some(removed)) => hidden.splice(start, removed, &kept),
            _ => false,
        };
        if !agreed || hidden.chars() != after {
            hidden.set("");
            self.editor.set_text("");
        }
        self.settle_peek();
        if !self.peek {
            cx.forget_shown();
        }
    }

    /// A text area: a field whose text wraps at `width` logical pixels, `lines` of it shown.
    pub(crate) fn area(
        name: &str,
        text: &str,
        (size, rtl): (f32, bool),
        width: f32,
        lines: usize,
    ) -> Self {
        let mut area = Self::new(name, "", size, rtl);
        area.multiline = true;
        area.set_text(text);
        area.editor.set_width(Some(width));
        area.lines = lines.max(1);
        area
    }

    /// The height of one line of text: the first line's, or 1.25 times the font size when
    /// Parley has none.
    pub(crate) fn line_height(&mut self, cx: &mut TextContext) -> f32 {
        let size = self.size;
        let layout = self.layout(cx);
        let first = layout.lines().next().map(|l| l.metrics().line_height);
        first.filter(|h| *h > 0.0).unwrap_or(size * 1.25)
    }

    /// The height of the text a text area shows: its lines.
    pub(crate) fn view_height(&mut self, cx: &mut TextContext) -> f32 {
        self.lines as f32 * self.line_height(cx)
    }

    /// Scrolls by `dy` logical pixels, down when positive, within the text; returns whether
    /// the text moved.
    pub(crate) fn scroll_by(&mut self, cx: &mut TextContext, dy: f32) -> bool {
        // A single line follows its caret across instead: see `origin`.
        if !self.multiline {
            return false;
        }
        let most = (self.layout(cx).height() - self.view_height(cx)).max(0.0);
        let to = (self.offset + dy).min(most).max(0.0);
        let moved = to != self.offset;
        self.offset = to;
        moved
    }

    /// The caret's rectangle in the field's layout, or, while the input method hides the caret,
    /// one at its preedit's end.
    pub(crate) fn caret_or_preedit(&mut self, cx: &mut TextContext) -> Option<parley::BoundingBox> {
        if let Some(caret) = self.caret(cx, 1.5) {
            return Some(caret);
        }
        let end = self.editor.raw_compose().as_ref()?.end;
        let layout = self.layout(cx);
        let end = parley::Cursor::from_byte_index(layout, end, parley::Affinity::Upstream);
        Some(end.geometry(layout, 1.5))
    }

    /// Scrolls a text area the least that brings the caret's line into view, and no further
    /// than the text; while the input method hides the caret, the line of its preedit's end.
    pub(crate) fn scroll_to_caret(&mut self, cx: &mut TextContext) {
        if !self.multiline {
            return;
        }
        let view = self.view_height(cx);
        if let Some(c) = self.caret_or_preedit(cx) {
            let (top, bottom) = (c.y0 as f32, c.y1 as f32);
            if top < self.offset {
                self.offset = top;
            } else if bottom > self.offset + view {
                self.offset = bottom - view;
            }
        }
        self.scroll_by(cx, 0.0);
    }

    /// The byte ranges of the committed text's lines as they are seen, wrapped, in order, which
    /// together cover all of it; the empty line after a final newline is an empty range. Before
    /// the layout is made again after an edit, and while the input method composes, the whole
    /// text is one range.
    pub(crate) fn line_ranges(&self) -> Vec<std::ops::Range<usize>> {
        let len = self.text().len();
        let layout = self.editor.try_layout().filter(|_| !self.is_composing());
        let mut starts: Vec<usize> = layout.map_or_else(Vec::new, |l| {
            l.lines().map(|line| line.text_range().start).collect()
        });
        // A text that ends in a newline ends in an empty line, which starts at its end.
        starts.retain(|&s| s > 0 && s <= len);
        starts.dedup();
        starts.insert(0, 0);
        let ends = starts.iter().skip(1).copied().chain([len]);
        starts.iter().zip(ends).map(|(&s, e)| s..e).collect()
    }

    /// The committed text, without the preedit.
    pub fn text(&self) -> String {
        self.editor.text().to_string()
    }

    /// The text as displayed, with the preedit in place.
    pub fn shown(&self) -> &str {
        self.editor.raw_text()
    }

    /// The selection's anchor and focus, the caret when they are one, as byte offsets in the
    /// committed text; none while the input method composes.
    pub(crate) fn selection(&self) -> Option<(usize, usize)> {
        let selection = self.editor.raw_selection();
        let ends = (selection.anchor().index(), selection.focus().index());
        (!self.is_composing()).then_some(ends)
    }

    /// Whether the selection is more than the caret; never while the input method composes.
    pub(crate) fn has_selection(&self) -> bool {
        self.selection()
            .is_some_and(|(anchor, focus)| anchor != focus)
    }

    /// Whether an input method's composition is in progress.
    pub fn is_composing(&self) -> bool {
        self.editor.is_composing()
    }

    /// Replaces the whole text, as an assistive technology's SetValue does, with the characters
    /// of `text` the field keeps: a `\r` of a `\r\n` goes, so the text's only newline is `\n`.
    /// No undo goes back past it.
    pub fn set_text(&mut self, text: &str) {
        self.column = None;
        self.history = History::default();
        if !self.multiline {
            self.offset = 0.0;
        }
        if let Some(hidden) = self.hidden.as_mut() {
            let kept = printable(text, false);
            self.editor.set_text(&mask(kept.chars().count()));
            hidden.set(&kept);
            self.settle_peek();
            return;
        }
        self.editor.set_text(&printable(text, self.multiline));
    }

    /// Moves the caret to the end of the text.
    pub(crate) fn move_to_end(&mut self, cx: &mut TextContext) {
        self.driver(cx).move_to_text_end();
    }

    /// Types `text` at the caret, replacing the selection.
    pub fn insert(&mut self, cx: &mut TextContext, text: &str) {
        if self.is_password() {
            self.edit_password(cx, text, |driver, masks| {
                driver.insert_or_replace_selection(masks)
            });
            return;
        }
        self.change(cx, one_char(text), |driver| {
            driver.insert_or_replace_selection(text)
        });
    }

    /// The field as it is, for undo to come back to; none while the input method composes, and
    /// never of a password field, whose text would outlive its deletion, or of a field that
    /// takes what is typed only, an answer to a question that may be as private.
    fn past(&self) -> Option<Past> {
        if self.is_password() || self.typed_only {
            return None;
        }
        let selection = self.selection()?;
        let text = self.text();
        Some(Past { text, selection })
    }

    /// Does `edit`, which undo takes back: with the characters typed just before it if it is
    /// `typed` right after them, within a word.
    fn change(
        &mut self,
        cx: &mut TextContext,
        typed: bool,
        edit: impl FnOnce(&mut parley::PlainEditorDriver<'_, Brush>),
    ) {
        let before = self.past();
        edit(&mut self.driver(cx));
        self.remember(before, typed);
    }

    /// Keeps `before`, the field as it was before an edit that has been done, for undo; nothing
    /// if the text is the same.
    fn remember(&mut self, before: Option<Past>, typed: bool) {
        let Some(before) = before else {
            return;
        };
        let text = self.text();
        if before.text == text {
            return;
        }
        let (anchor, at) = before.selection;
        let ends_word = |end: usize| {
            let last = |t: Option<&str>| t.and_then(|t| t.chars().next_back());
            let next = text.get(end..).and_then(|t| t.chars().next());
            last(text.get(..end)).is_some_and(char::is_whitespace)
                && !next.is_some_and(char::is_whitespace)
        };
        let goes_on = typed && anchor == at && self.history.typing == Some(at) && !ends_word(at);
        if !goes_on {
            self.history.undo.push_back(before);
            if self.history.undo.len() > History::MOST {
                self.history.undo.pop_front();
            }
        }
        self.history.redo.clear();
        self.history.typing = self.selection().map(|(_, at)| at).filter(|_| typed);
    }

    /// Takes the last edit back; whether there was one.
    pub(crate) fn undo(&mut self, cx: &mut TextContext) -> bool {
        self.travel(cx, |history, now| {
            let past = history.undo.pop_back()?;
            history.redo.push(now);
            Some(past)
        })
    }

    /// Does again the last edit undo took back; whether there was one.
    pub(crate) fn redo(&mut self, cx: &mut TextContext) -> bool {
        self.travel(cx, |history, now| {
            let past = history.redo.pop()?;
            history.undo.push_back(now);
            Some(past)
        })
    }

    /// Puts the field back as `take` finds it in the history, given the field as it is.
    fn travel(
        &mut self,
        cx: &mut TextContext,
        take: impl FnOnce(&mut History, Past) -> Option<Past>,
    ) -> bool {
        let Some(now) = self.past() else {
            return false;
        };
        let Some(past) = take(&mut self.history, now) else {
            return false;
        };
        self.history.typing = None;
        self.editor.set_text(&past.text);
        let (anchor, focus) = past.selection;
        self.select_bytes(cx, anchor, focus);
        true
    }

    /// Deletes the selection, or the word before the caret (`back`) or after it. A password
    /// field's whole text is one word, as in GTK: where a deletion stopped would tell where its
    /// words are.
    pub(crate) fn delete_word(&mut self, cx: &mut TextContext, back: bool) {
        if self.is_password() {
            let len = self.editor.raw_text().len();
            let at = self.editor.raw_selection().focus().index();
            let (start, end) = if back { (0, at) } else { (at, len) };
            let selected = self.has_selection();
            self.edit_password(cx, "", |driver, _| {
                if !selected {
                    driver.select_byte_range(start, end);
                }
                driver.delete_selection();
            });
            return;
        }
        self.change(cx, false, |driver| {
            if !back {
                return driver.delete_word();
            }
            driver.refresh_layout();
            // At the end of the text Parley 0.14 starts from the character before the caret, and
            // takes the word before with a last word of one character.
            let selection = driver.editor.raw_selection();
            let layout = driver.editor.try_layout();
            let short = layout
                .filter(|_| selection.is_collapsed())
                .and_then(|layout| match selection.focus().logical_clusters(layout) {
                    [Some(last), None] if last.is_word_boundary() && !last.is_space_or_nbsp() => {
                        Some(last.text_range())
                    }
                    _ => None,
                });
            if let Some(word) = short {
                driver.select_byte_range(word.start, word.end);
            }
            // The selection, when there is one.
            driver.backdelete_word();
        });
    }

    /// Moves the caret by `step`; with `select`, the selection's end instead, but in a trusted
    /// field, which keeps none. A password field's whole text is one word, as in GTK: where the
    /// caret stopped would tell where its words are.
    pub(crate) fn step(&mut self, cx: &mut TextContext, step: Step, select: bool) {
        let select = select && !self.trusted;
        let step = match step {
            Step::WordLeft | Step::WordRight if self.is_password() => {
                if (step == Step::WordLeft) == self.rtl {
                    Step::TextEnd
                } else {
                    Step::TextStart
                }
            }
            step => step,
        };
        if matches!(step, Step::LineStart | Step::LineEnd) {
            return self.step_in_line(cx, step == Step::LineEnd, select);
        }
        let mut driver = self.driver(cx);
        match (step, select) {
            (Step::WordLeft, false) => driver.move_word_left(),
            (Step::WordLeft, true) => driver.select_word_left(),
            (Step::WordRight, false) => driver.move_word_right(),
            (Step::WordRight, true) => driver.select_word_right(),
            (Step::TextStart, false) => driver.move_to_text_start(),
            (Step::TextStart, true) => driver.select_to_text_start(),
            (Step::TextEnd, false) => driver.move_to_text_end(),
            (Step::TextEnd, true) => driver.select_to_text_end(),
            (Step::LineStart | Step::LineEnd, _) => {}
        }
    }

    /// Moves the caret to the start or the end of its line, before the newline; with `select`,
    /// the selection's end. The line is the caret's by its byte offset: Parley 0.14 finds it by
    /// where the caret is drawn, which at the start of a right-to-left line is the line below.
    fn step_in_line(&mut self, cx: &mut TextContext, end: bool, select: bool) {
        let (line, ranges) = self.caret_line(cx);
        let Some(range) = ranges.get(line) else {
            return;
        };
        let text = self.editor.raw_text().get(range.clone());
        let newline = text.is_some_and(|t| t.ends_with('\n'));
        let (at, affinity) = match (end, newline) {
            (false, _) => (range.start, parley::Affinity::Downstream),
            (true, true) => (range.end - 1, parley::Affinity::Downstream),
            // Upstream: the end of a wrapped line, not the start of the next.
            (true, false) => (range.end, parley::Affinity::Upstream),
        };
        let mut driver = self.driver(cx);
        let caret = parley::Cursor::from_byte_index(driver.layout(), at, affinity);
        let selection = if select {
            driver.editor.raw_selection().extend(caret)
        } else {
            caret.into()
        };
        driver.set_selection(selection);
    }

    /// Deletes the selection, or the cluster before the caret.
    pub fn backspace(&mut self, cx: &mut TextContext) {
        if self.is_password() {
            self.edit_password(cx, "", |driver, _| driver.backdelete());
            return;
        }
        self.change(cx, false, |driver| driver.backdelete());
    }

    /// Deletes the selection, or the cluster after the caret.
    pub fn delete(&mut self, cx: &mut TextContext) {
        if self.is_password() {
            self.edit_password(cx, "", |driver, _| driver.delete());
            return;
        }
        self.change(cx, false, |driver| driver.delete());
    }

    /// Moves the caret one cluster to the left on screen, which is backwards in left-to-right
    /// text and forwards in right-to-left text.
    pub fn left(&mut self, cx: &mut TextContext) {
        self.driver(cx).move_left();
    }

    /// Moves the caret one cluster to the right on screen, which is forwards in left-to-right text and backwards in right-to-left text.
    pub fn right(&mut self, cx: &mut TextContext) {
        self.driver(cx).move_right();
    }

    /// Moves the caret to the line above as it is seen, keeping its horizontal position; on the
    /// first line, to its start.
    pub fn up(&mut self, cx: &mut TextContext) {
        self.vertical(cx, false);
    }

    /// Moves the caret to the line below as it is seen, keeping its horizontal position; on the
    /// last line, to its end.
    pub fn down(&mut self, cx: &mut TextContext) {
        self.vertical(cx, true);
    }

    /// Up or down a line, to the point of the line's middle at the column the caret had before
    /// the first of these moves, as GTK's text view keeps it, an empty line between included; to
    /// an empty line, to its start. Parley's own moves start from the line its caret is drawn
    /// on, which Parley 0.12 gets wrong for a right-to-left caret on an empty line (see `caret`),
    /// and forget the column at a move to a byte.
    fn vertical(&mut self, cx: &mut TextContext, down: bool) {
        let (line, ranges) = self.caret_line(cx);
        let x = match self.column {
            Some(x) => x,
            None => self.caret(cx, 0.0).map_or(0.0, |c| c.x0 as f32),
        };
        let target = if down {
            line.checked_add(1)
        } else {
            line.checked_sub(1)
        };
        let layout = self.layout(cx);
        let middle = target.and_then(|t| layout.get(t)).map(|l| {
            let m = l.metrics();
            (m.block_min_coord + m.block_max_coord) / 2.0
        });
        let range = target.and_then(|t| ranges.get(t));
        let empty = self.empty_line(range);
        // The target line's newline, which the caret stays before: from the leading side of a
        // right-to-left newline Parley puts it after, on the line below.
        let text = self.editor.raw_text();
        let ends_in_newline =
            |r: &&std::ops::Range<usize>| text.get((*r).clone()).is_some_and(|t| t.ends_with('\n'));
        let newline = range.filter(ends_in_newline).map(|r| r.end - 1);
        let mut driver = self.driver(cx);
        match (middle, range) {
            (Some(_), Some(r)) if empty => driver.move_to_byte(r.start),
            (Some(y), _) => {
                driver.move_to_point(x, y);
                let at = driver.editor.raw_selection().focus().index();
                if let Some(newline) = newline.filter(|&n| at > n) {
                    driver.move_to_byte(newline);
                }
            }
            // Past the last line, to its end; before the first, to its start.
            (None, _) if down => driver.move_to_text_end(),
            (None, _) => driver.move_to_text_start(),
        }
        self.column = Some(x);
    }

    /// The line the caret is on, by its byte offset, and the byte ranges of the layout's lines: a
    /// line holds the offsets from its start to before its end, the last line also the end. A
    /// caret at the start of a line that a wrap began, drawn at the end of the line before (its
    /// affinity upstream), is on the line before.
    fn caret_line(&mut self, cx: &mut TextContext) -> (usize, Vec<std::ops::Range<usize>>) {
        let focus = self.editor.raw_selection().focus();
        let index = focus.index();
        let ranges: Vec<_> = self.layout(cx).lines().map(|l| l.text_range()).collect();
        let last = ranges.len().saturating_sub(1);
        let line = ranges.iter().position(|r| r.contains(&index));
        let line = line.unwrap_or(last);
        let before_caret = self.editor.raw_text().get(..index);
        let wrapped = before_caret.is_some_and(|t| !t.ends_with('\n'));
        let upstream = focus.affinity() == parley::Affinity::Upstream;
        let starts = ranges.get(line).is_some_and(|r| r.start == index);
        let before = line > 0 && starts && wrapped && upstream;
        (line - usize::from(before), ranges)
    }

    /// Whether the line of `range` is empty, or holds only its newline, while nothing composes.
    fn empty_line(&self, range: Option<&std::ops::Range<usize>>) -> bool {
        let text = range.and_then(|r| self.editor.raw_text().get(r.clone()));
        let empty = text.is_some_and(|t| t.trim_end_matches('\n').is_empty());
        empty && !self.is_composing()
    }

    /// Shows the input method's preedit; an empty preedit ends the composition without text.
    /// `cursor` is a byte range in the preedit; one that does not fall on its characters'
    /// boundaries hides the caret instead.
    pub fn compose(&mut self, cx: &mut TextContext, preedit: &str, cursor: Option<(usize, usize)>) {
        let cursor = cursor.filter(|&(start, end)| {
            start <= end && preedit.is_char_boundary(start) && preedit.is_char_boundary(end)
        });
        let password = self.is_password();
        // A composition that starts deletes the selection.
        if !self.is_composing() {
            self.history.composed = self.past();
        }
        let mut driver = self.driver(cx);
        // A password field shows no preedit: it would draw the characters it hides.
        if preedit.is_empty() || password {
            driver.clear_compose();
        } else {
            driver.set_compose(preedit, cursor);
        }
        if !self.is_composing() {
            let before = self.history.composed.take();
            self.remember(before, false);
        }
    }

    /// Commits `text` from the input method, replacing the preedit.
    pub fn commit(&mut self, cx: &mut TextContext, text: &str) {
        if self.is_password() {
            self.insert(cx, text);
            return;
        }
        let composed = self.history.composed.take();
        let typed = composed.is_none() && one_char(text);
        let before = composed.or_else(|| self.past());
        let mut driver = self.driver(cx);
        driver.clear_compose();
        driver.insert_or_replace_selection(text);
        self.remember(before, typed);
    }

    /// The selected text, if the selection is not the caret; none while the input method
    /// composes.
    /// A password field's selection gives none: nothing is copied, cut, offered as the primary
    /// selection or dragged out of it, as GTK's password entry refuses them.
    pub(crate) fn selected_text(&self) -> Option<String> {
        if self.is_password() {
            return None;
        }
        self.editor.selected_text().map(str::to_owned)
    }

    /// Moves the selection's focus one cluster to the left on screen, as Shift+Left does; a
    /// trusted field's caret moves instead.
    pub(crate) fn select_left(&mut self, cx: &mut TextContext) {
        if self.trusted {
            return self.left(cx);
        }
        self.driver(cx).select_left();
    }

    /// Moves the selection's focus one cluster to the right on screen, as Shift+Right does; a
    /// trusted field's caret moves instead.
    pub(crate) fn select_right(&mut self, cx: &mut TextContext) {
        if self.trusted {
            return self.right(cx);
        }
        self.driver(cx).select_right();
    }

    /// Selects the whole text; a trusted field's caret moves to its end.
    pub(crate) fn select_all(&mut self, cx: &mut TextContext) {
        if self.trusted {
            return self.move_to_end(cx);
        }
        self.driver(cx).select_all();
    }

    /// Puts the selection's anchor and focus at byte offsets `anchor` and `focus` of the text,
    /// each clamped to it; an offset inside a character leaves that end where it was. A trusted
    /// field's caret goes to `focus`.
    pub(crate) fn select_bytes(&mut self, cx: &mut TextContext, anchor: usize, focus: usize) {
        let len = self.text().len();
        let trusted = self.trusted;
        let mut driver = self.driver(cx);
        if trusted {
            return driver.move_to_byte(focus.min(len));
        }
        driver.move_to_byte(anchor.min(len));
        driver.extend_selection_to_byte(focus.min(len));
    }

    /// Puts the caret at the point of the layout nearest `(x, y)`, as a press does.
    pub(crate) fn press_at(&mut self, cx: &mut TextContext, x: f32, y: f32) {
        if let Some(layout) = self.peek_layout(cx) {
            // The point in the characters shown, as the masks before it.
            let byte = parley::Cursor::from_point(layout, x, y).index();
            let shown = self.password_text().unwrap_or_default();
            let chars = shown.get(..byte).map_or(0, |s| s.chars().count());
            return self
                .driver(cx)
                .move_to_byte(chars.saturating_mul(MASK.len_utf8()));
        }
        self.driver(cx).move_to_point(x, y);
    }

    /// Moves the selection's focus to the point of the layout nearest `(x, y)`, as a drag does;
    /// a trusted field's caret moves instead.
    pub(crate) fn drag_to(&mut self, cx: &mut TextContext, x: f32, y: f32) {
        if self.trusted {
            return self.press_at(cx, x, y);
        }
        self.driver(cx).extend_selection_to_point(x, y);
    }

    /// The rectangles of the selected text in the layout; none for a caret.
    pub(crate) fn selection_boxes(&self) -> Vec<parley::BoundingBox> {
        let boxes = self.editor.selection_geometry();
        boxes.into_iter().map(|(b, _)| b).collect()
    }

    /// Where the layout's origin is in `r`, the rectangle the field has for its text
    /// (`Ui::field_text_rect`), with `padding` inside its edges: a text area's lines from its
    /// scroll offset down, a single line centred and from the start edge. A line longer than the
    /// field scrolls by the least that brings its caret into view with `follow`, as the focused
    /// field is drawn; without, it stays as it was drawn last.
    pub(crate) fn origin(
        &mut self,
        cx: &mut TextContext,
        r: Rect,
        (padding, rtl): (f32, bool),
        follow: bool,
    ) -> (f32, f32) {
        if self.multiline {
            return (r.x + padding, r.y + padding / 2.0 - self.offset);
        }
        let (width, height) = match self.peek_layout(cx) {
            Some(layout) => (layout.width(), layout.height()),
            None => {
                let layout = self.layout(cx);
                (layout.width(), layout.height())
            }
        };
        // How far the caret is from the start edge of the text; past its end after a space.
        let caret = self.caret_or_preedit(cx).map_or(0.0, |c| c.x0 as f32);
        let caret = if rtl { width - caret } else { caret };
        let view = (r.w - 2.0 * padding).max(0.0);
        let most = (width.max(caret) - view).max(0.0);
        if follow {
            self.offset = self.offset.max(caret - view).min(caret);
        }
        self.offset = self.offset.clamp(0.0, most);
        let x = if rtl {
            r.x + r.w - padding - width + self.offset
        } else {
            r.x + padding - self.offset
        };
        (x, r.y + (r.h - height) / 2.0)
    }

    /// Parley's editing driver, for a change of the caret or the text; one but a move up or down
    /// forgets the column those keep.
    fn driver<'a>(&'a mut self, cx: &'a mut TextContext) -> parley::PlainEditorDriver<'a, Brush> {
        self.column = None;
        self.settle_direction();
        self.editor.driver(&mut cx.fonts, &mut cx.layouts)
    }

    pub(crate) fn layout(&mut self, cx: &mut TextContext) -> &Layout<Brush> {
        self.settle_direction();
        self.editor.layout(&mut cx.fonts, &mut cx.layouts)
    }

    /// Gives the editor the direction its text reads in now, the input method's preedit
    /// included.
    fn settle_direction(&mut self) {
        let direction = base_direction(self.editor.raw_text(), self.rtl);
        if self.editor.base_direction() != direction {
            self.editor.set_base_direction(direction);
        }
    }

    /// The caret's rectangle in the field's layout, `width` wide.
    pub(crate) fn caret(
        &mut self,
        cx: &mut TextContext,
        width: f32,
    ) -> Option<parley::BoundingBox> {
        if let Some(layout) = self.peek_layout(cx) {
            let at = parley::Cursor::from_byte_index(
                layout,
                self.peek_caret_byte(),
                parley::Affinity::Downstream,
            );
            return Some(at.geometry(layout, width));
        }
        let (line, ranges) = self.caret_line(cx);
        // On an empty line (one that holds no more than its newline) the caret is at its start
        // edge: Parley 0.12 draws a right-to-left caret there on the line below.
        let collapsed = self.editor.raw_selection().is_collapsed();
        let empty = collapsed && self.empty_line(ranges.get(line));
        let layout = self.editor.layout(&mut cx.fonts, &mut cx.layouts);
        let metrics = layout.get(line).map(|l| *l.metrics());
        let drawn = self.editor.cursor_geometry(width);
        // At the right end of a line above another, as the start of a right-to-left one is,
        // Parley 0.14 draws it on the line below too.
        let below = |m: &parley::LineMetrics| {
            drawn.is_some_and(|c| (c.y0 + c.y1) / 2.0 > f64::from(m.block_max_coord))
        };
        let x = match metrics {
            Some(m) if empty => m.offset,
            Some(m) if below(&m) => m.offset + m.advance,
            _ => return drawn,
        };
        metrics.map(|m| {
            parley::BoundingBox::new(
                f64::from(x),
                f64::from(m.block_min_coord),
                f64::from(x + width),
                f64::from(m.block_max_coord),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// While a trusted field shows its characters, its caret and a press are placed in them, not
    /// in the masks, which are wider than an `i`; its masks stay its text.
    #[test]
    fn a_trusted_field_showing_its_characters_places_its_caret_in_them() {
        let mut cx = TextContext::default();
        let mut field = TextField::trusted_password("Password", 15.0, false);
        field.insert(&mut cx, "iiii");
        let masked = field.caret(&mut cx, 1.5).map(|b| b.x0);
        assert!(field.set_peek(true));
        let shown = field.caret(&mut cx, 1.5).map(|b| b.x0);
        let width = field.drawn_layout(&mut cx).width();
        assert!(shown < masked, "{shown:?} {masked:?}");
        assert_eq!(field.text(), mask(4), "the masks stay");
        // A press past the characters shown puts the caret after the last of them, where the
        // masks would have put it after the second.
        field.press_at(&mut cx, 0.0, 1.0);
        assert_eq!(field.selection(), Some((0, 0)));
        field.press_at(&mut cx, width + 1.0, 1.0);
        let end = 4 * MASK.len_utf8();
        assert_eq!(field.selection(), Some((end, end)));
        assert!(field.set_peek(false));
        assert_eq!(field.caret(&mut cx, 1.5).map(|b| b.x0), masked);
    }

    /// Only a trusted password field shows its characters.
    #[test]
    fn a_plain_password_field_never_shows_its_characters() {
        let mut cx = TextContext::default();
        let mut field = TextField::password("Password", 15.0, false);
        field.insert(&mut cx, "abc");
        assert!(!field.set_peek(true));
        assert!(!field.is_peeking());
        assert_eq!(
            field.drawn_layout(&mut cx).width(),
            field.layout(&mut cx).width()
        );
    }

    /// An edit the masks and the hidden text cannot agree on, here one that leaves the caret
    /// before what it inserted, empties both, in either direction: the field never keeps a
    /// secret its masks do not count, nor one the person did not type.
    #[test]
    fn a_password_edit_the_masks_cannot_follow_empties_the_field() {
        for rtl in [false, true] {
            let mut cx = TextContext::default();
            let mut field = TextField::password("Password", 15.0, rtl);
            field.insert(&mut cx, "abc");
            assert_eq!(field.password_text(), Some("abc"), "rtl {rtl}");
            field.select_all(&mut cx);
            field.edit_password(&mut cx, "xyz", |driver, masks| {
                driver.insert_or_replace_selection(masks);
                driver.move_to_text_start();
            });
            assert_eq!(field.password_text(), Some(""), "rtl {rtl}");
            assert_eq!(field.editor.text().chars().count(), 0, "rtl {rtl}");
        }
    }

    /// The caret's byte offset, its line, and its horizontal position.
    fn caret_at(cx: &mut TextContext, field: &mut TextField) -> (usize, usize, f64) {
        let index = field.editor.raw_selection().focus().index();
        let line = field.caret_line(cx).0;
        let x = field.caret(cx, 1.0).map_or(f64::NAN, |c| c.x0);
        (index, line, x)
    }

    /// Run by `a_latin_line_is_as_tall_under_arabic_and_hebrew_as_under_english` in a process of
    /// its own per locale: fontconfig reads the locale once per process.
    const IN_THIS_LOCALE: &str = "text::tests::a_latin_line_in_this_locale";

    #[test]
    #[ignore = "run by a_latin_line_is_as_tall_under_arabic_and_hebrew_as_under_english"]
    fn a_latin_line_in_this_locale() {
        let mut cx = TextContext::default();
        let collection = &mut cx.fonts.collection;
        let first = collection.generic_families(GenericFamily::SansSerif).next();
        let family = first
            .and_then(|id| collection.family_name(id))
            .map(str::to_owned);
        // GTK's Latin font in the rig and on the image, and its line at the theme's 15 px.
        assert_eq!(family.as_deref(), Some("Noto Sans"));
        let body = TextStyle::default();
        assert_eq!(
            cx.layout("Keyboard layout", 15.0, true, &body).height(),
            20.0
        );
    }

    #[test]
    fn a_style_sets_the_size_the_weight_and_the_features() {
        let mut cx = TextContext::default();
        let width = |cx: &mut TextContext, text: &str, style: &TextStyle| {
            cx.layout(text, 15.0, false, style).width()
        };
        let body = TextStyle::default();
        let display = TextStyle {
            scale: 5.0,
            weight: 300,
            features: vec![*b"tnum"],
        };
        let (small, large) = (
            cx.layout("45", 15.0, false, &body),
            cx.layout("45", 15.0, false, &display),
        );
        assert!(
            large.height() > 4.0 * small.height(),
            "{} at 5 times {}",
            large.height(),
            small.height()
        );
        let bold = TextStyle {
            weight: 700,
            ..TextStyle::default()
        };
        assert!(width(&mut cx, "Volume", &bold) > width(&mut cx, "Volume", &body));
        // Noto Sans's figures are of one width already; its proportional ones show that a
        // feature reaches the shaping, and tnum keeps them of one width.
        let proportional = TextStyle {
            features: vec![*b"pnum"],
            ..TextStyle::default()
        };
        let tabular = TextStyle {
            features: vec![*b"tnum"],
            ..TextStyle::default()
        };
        assert_eq!(width(&mut cx, "111", &body), width(&mut cx, "000", &body));
        assert!(width(&mut cx, "111", &proportional) < width(&mut cx, "000", &proportional));
        assert_eq!(
            width(&mut cx, "111", &tabular),
            width(&mut cx, "000", &tabular)
        );
    }

    #[test]
    fn a_latin_line_is_as_tall_under_arabic_and_hebrew_as_under_english() {
        let test = std::env::current_exe().expect("the test binary");
        for locale in ["en_US.UTF-8", "ar_EG.UTF-8", "he_IL.UTF-8"] {
            let run = std::process::Command::new(&test)
                .args(["--exact", IN_THIS_LOCALE, "--ignored", "--test-threads=1"])
                .env("LANG", locale)
                .env_remove("LC_ALL")
                .env_remove("LC_CTYPE")
                .env_remove("FC_LANG")
                .output()
                .expect("the test binary runs");
            let stdout = String::from_utf8_lossy(&run.stdout);
            assert!(run.status.success(), "{locale}: {stdout}");
            assert!(stdout.contains("1 passed"), "{locale}: {stdout}");
        }
    }

    #[test]
    fn up_and_down_keep_the_column_across_an_empty_line() {
        let mut cx = TextContext::default();
        for (rtl, top, bottom) in [(false, "abcdef", "xyz"), (true, "אבגדהו", "זחט")] {
            let text = format!("{top}\n\n{bottom}");
            let mut area = TextField::area("Notes", &text, (15.0, rtl), 300.0, 3);
            let column5 = top.char_indices().nth(5).map(|(i, _)| i).unwrap();
            area.editor
                .driver(&mut cx.fonts, &mut cx.layouts)
                .move_to_byte(column5);
            area.down(&mut cx);
            assert_eq!(caret_at(&mut cx, &mut area).1, 1, "rtl {rtl}");
            // Clamped to the end of the shorter line, as in a GTK text view.
            area.down(&mut cx);
            assert_eq!(caret_at(&mut cx, &mut area).0, text.len(), "rtl {rtl}");
            // And back at column 5, through the empty line.
            area.up(&mut cx);
            area.up(&mut cx);
            assert_eq!(caret_at(&mut cx, &mut area).0, column5, "rtl {rtl}");
        }
    }

    #[test]
    fn up_and_down_keep_the_column_across_wrapped_lines() {
        let mut cx = TextContext::default();
        for (rtl, word) in [(false, "word "), (true, "שלום ")] {
            let text = word.repeat(30);
            let mut area = TextField::area("Notes", &text, (15.0, rtl), 100.0, 3);
            let column2 = text.char_indices().nth(2).map(|(i, _)| i).unwrap();
            area.editor
                .driver(&mut cx.fonts, &mut cx.layouts)
                .move_to_byte(column2);
            let (_, line, x) = caret_at(&mut cx, &mut area);
            assert_eq!(line, 0, "rtl {rtl}");
            for n in 1..=3 {
                area.down(&mut cx);
                let (_, line, at) = caret_at(&mut cx, &mut area);
                assert_eq!(line, n, "rtl {rtl}");
                assert!((at - x).abs() < 1.0, "rtl {rtl}: line {n} at {at}, not {x}");
            }
            for _ in 0..3 {
                area.up(&mut cx);
            }
            assert_eq!(caret_at(&mut cx, &mut area).0, column2, "rtl {rtl}");
        }
    }

    #[test]
    fn a_move_that_is_not_up_or_down_forgets_the_column() {
        let mut cx = TextContext::default();
        let text = "abcdef\nxy\nabcdef";
        let mut area = TextField::area("Notes", text, (15.0, false), 300.0, 3);
        area.editor
            .driver(&mut cx.fonts, &mut cx.layouts)
            .move_to_byte(5);
        area.down(&mut cx);
        assert_eq!(caret_at(&mut cx, &mut area).0, 9);
        // Back at the end of "xy", but by Left and Right: Down starts from there, column 2.
        area.left(&mut cx);
        area.right(&mut cx);
        area.down(&mut cx);
        assert_eq!(caret_at(&mut cx, &mut area).0, 12);
    }

    #[test]
    fn down_onto_a_shorter_wrapped_line_stays_on_it() {
        let mut cx = TextContext::default();
        let word = "mmmmmm";
        let width = cx.layout(word, 15.0, false, &TextStyle::default()).width() + 2.0;
        let text = format!("{word} i {word}");
        let mut area = TextField::area("Notes", &text, (15.0, false), width, 3);
        let ranges: Vec<_> = area
            .layout(&mut cx)
            .lines()
            .map(|l| l.text_range())
            .collect();
        assert_eq!(ranges, [0..7, 7..9, 9..15], "the wraps the test needs");
        area.editor
            .driver(&mut cx.fonts, &mut cx.layouts)
            .move_to_byte(6);
        // Past the end of "i ": at the wrap, drawn at the end of the second line.
        area.down(&mut cx);
        assert_eq!(caret_at(&mut cx, &mut area).1, 1);
        area.down(&mut cx);
        assert_eq!(caret_at(&mut cx, &mut area).1, 2);
    }

    #[test]
    fn down_onto_a_shorter_right_to_left_line_ends_before_its_newline() {
        let mut cx = TextContext::default();
        let (long, short) = ("אבגדהוזח", "אב");
        let text = format!("{long}\n{short}\n{long}");
        let mut area = TextField::area("Notes", &text, (15.0, true), 300.0, 3);
        let column6 = long.char_indices().nth(6).map(|(i, _)| i).unwrap();
        area.editor
            .driver(&mut cx.fonts, &mut cx.layouts)
            .move_to_byte(column6);
        // At the end of the short line, as in GTK, not past its newline on the line below.
        area.down(&mut cx);
        let end = long.len() + 1 + short.len();
        assert_eq!(caret_at(&mut cx, &mut area).0, end);
        assert_eq!(caret_at(&mut cx, &mut area).1, 1);
        area.down(&mut cx);
        assert_eq!(caret_at(&mut cx, &mut area).0, end + 1 + column6);
    }

    #[test]
    fn a_field_holds_only_the_newlines_it_keeps() {
        let mut area = TextField::area("Notes", "a\r\nb", (15.0, false), 300.0, 3);
        assert_eq!(area.text(), "a\nb");
        area.set_text("c\r\nd");
        assert_eq!(area.text(), "c\nd");
        let field = TextField::new("Name", "a\r\nb", 15.0, false);
        assert_eq!(field.text(), "ab");
    }

    #[test]
    fn the_field_edits_and_composes() {
        let mut cx = TextContext::default();
        let mut field = TextField::new("Name", "", 15.0, false);
        field.insert(&mut cx, "abc");
        field.backspace(&mut cx);
        assert_eq!(field.text(), "ab");
        field.left(&mut cx);
        field.insert(&mut cx, "x");
        assert_eq!(field.text(), "axb");

        // A dead key's preedit is shown but not committed; the commit replaces it.
        field.compose(&mut cx, "´", Some((0, 2)));
        assert!(field.is_composing());
        assert_eq!(field.text(), "axb");
        assert_eq!(field.shown(), "ax´b");
        field.commit(&mut cx, "é");
        assert!(!field.is_composing());
        assert_eq!(field.text(), "axéb");

        // An empty preedit cancels the composition without inserting anything.
        field.compose(&mut cx, "~", None);
        field.compose(&mut cx, "", None);
        assert!(!field.is_composing());
        assert_eq!(field.text(), "axéb");

        // A cursor from outside that splits a character, or runs backwards, is not trusted.
        for cursor in [(1, 1), (0, 9), (2, 0)] {
            field.compose(&mut cx, "é", Some(cursor));
            assert_eq!(field.shown(), "axééb", "{cursor:?}");
        }
        field.compose(&mut cx, "", None);

        field.set_text("שלום");
        assert_eq!(field.text(), "שלום");
    }

    /// A field holding `text` with the caret at `at`.
    fn field_at(cx: &mut TextContext, text: &str, rtl: bool, at: usize) -> TextField {
        let mut field = TextField::new("Name", text, 15.0, rtl);
        field.select_bytes(cx, at, at);
        field
    }

    #[test]
    fn the_caret_steps_over_words_lines_and_the_whole_text() {
        let mut cx = TextContext::default();
        let cx = &mut cx;
        let steps = [
            (Step::WordLeft, 6),
            (Step::WordRight, 11),
            (Step::LineStart, 0),
            (Step::LineEnd, 15),
            (Step::TextStart, 0),
            (Step::TextEnd, 15),
        ];
        for (step, to) in steps {
            let mut field = field_at(cx, "hello brave you", false, 8);
            field.step(cx, step, false);
            assert_eq!(field.selection(), Some((to, to)), "{step:?}");
            let mut field = field_at(cx, "hello brave you", false, 8);
            field.step(cx, step, true);
            assert_eq!(field.selection(), Some((8, to)), "{step:?} with Shift");
        }

        // On screen a word to the left is forwards in right-to-left text.
        let words = "שלום עולם";
        let mut field = field_at(cx, words, true, 0);
        field.step(cx, Step::WordLeft, false);
        let (_, at) = field.selection().expect("a caret");
        assert!(at > 0 && at < words.len(), "{at}");
        field.step(cx, Step::WordRight, false);
        assert_eq!(field.selection(), Some((0, 0)));
    }

    /// Where the character at byte `at` is drawn across `layout`.
    fn drawn_at(layout: &Layout<Brush>, at: usize) -> f32 {
        parley::Cluster::from_byte_index(layout, at)
            .and_then(|c| c.visual_offset())
            .expect("a character drawn")
    }

    /// Whether the first character of `text` is drawn to the right of the last.
    fn backwards(layout: &Layout<Brush>, text: &str) -> bool {
        let end = text.char_indices().next_back().expect("a text").0;
        drawn_at(layout, 0) > drawn_at(layout, end)
    }

    #[test]
    fn a_text_reads_its_own_way_in_an_interface_of_either_direction() {
        let mut cx = TextContext::default();
        let style = TextStyle::default();
        for rtl in [false, true] {
            let mut reads_backwards =
                |text: &str| backwards(&cx.layout(text, 15.0, rtl, &style), text);
            // The first character on the left, and the full stop after the last word.
            for text in [
                "Rete di casa.",
                "Casa, שלום.",
                "2 file, תודה.",
                "\u{200E}(א) b.",
            ] {
                assert!(!reads_backwards(text), "{text:?} in rtl {rtl}");
            }
            for text in ["הבית שלי.", "שלום, Athanor.", "2 שלום.", "بيت Wi-Fi."] {
                assert!(reads_backwards(text), "{text:?} in rtl {rtl}");
            }
            // Without a letter, the interface's.
            for text in ["12:30 (5)", "●●●"] {
                assert_eq!(reads_backwards(text), rtl, "{text:?}");
            }
            assert_eq!(base_direction("", rtl), direction(rtl));
        }
    }

    #[test]
    fn a_text_of_either_direction_starts_from_the_edge_of_the_interface() {
        let mut cx = TextContext::default();
        let style = TextStyle::default();
        for text in ["Rete di casa", "הבית שלי"] {
            let inked = |layout: &Layout<Brush>| {
                let line = layout.lines().next().expect("a line");
                let m = *line.metrics();
                (m.offset, m.offset + m.advance)
            };
            let ltr = cx.layout_at(text, 15.0, false, &style, Some(300.0));
            assert_eq!(inked(&ltr).0, 0.0, "{text:?}");
            let rtl = cx.layout_at(text, 15.0, true, &style, Some(300.0));
            assert!((inked(&rtl).1 - 300.0).abs() < 0.5, "{text:?}");
            let mut area = TextField::area("Notes", text, (15.0, false), 300.0, 2);
            assert_eq!(inked(area.layout(&mut cx)).0, 0.0, "{text:?} in an area");
            let mut area = TextField::area("Notes", text, (15.0, true), 300.0, 2);
            let end = inked(area.layout(&mut cx)).1;
            assert!((end - 300.0).abs() < 0.5, "{text:?} in an area: {end}");
        }
    }

    #[test]
    fn a_field_reads_the_way_of_what_is_typed_and_a_password_the_way_of_the_interface() {
        let mut cx = TextContext::default();
        let cx = &mut cx;
        for rtl in [false, true] {
            let mut field = TextField::new("Name", "", 15.0, rtl);
            field.insert(cx, "שלום.");
            assert!(backwards(field.layout(cx), "שלום."), "rtl {rtl}");
            assert_eq!(field.selection(), Some((9, 9)));
            field.set_text("");
            field.compose(cx, "casa.", None);
            assert!(!backwards(field.layout(cx), "casa."), "rtl {rtl}");

            // Neither the masks nor the characters shown tell which script they are in.
            let mut password = TextField::trusted_password("Password", 15.0, rtl);
            for typed in ["שלום.", "casa."] {
                password.set_text("");
                password.insert(cx, typed);
                let masks = mask(typed.chars().count());
                assert_eq!(backwards(password.layout(cx), &masks), rtl, "{typed}");
                assert!(password.set_peek(true));
                let shown = password.drawn_layout(cx);
                assert_eq!(backwards(&shown, typed), rtl, "{typed} shown");
                assert!(password.set_peek(false));
            }
        }
    }

    #[test]
    fn home_and_end_stay_on_the_line_of_a_text_area() {
        let mut cx = TextContext::default();
        let cx = &mut cx;
        for rtl in [false, true] {
            let (first, last) = if rtl { ("אב", "גד") } else { ("ab", "cd") };
            let text = format!("{first}\n\n{last}");
            let mut area = TextField::area("Notes", &text, (15.0, rtl), 300.0, 4);
            let (empty, third) = (first.len() + 1, first.len() + 2);
            let mut ends = |at: usize| {
                area.select_bytes(cx, at, at);
                area.step(cx, Step::LineEnd, false);
                let end = area.selection().map(|(_, at)| at);
                area.step(cx, Step::LineStart, false);
                // Drawn on the line it is on.
                let (line, _) = area.caret_line(cx);
                let m = area.layout(cx).get(line).map(|l| *l.metrics());
                let (m, drawn) = (m.expect("a line"), area.caret(cx, 1.0).expect("a caret"));
                let middle = (drawn.y0 + drawn.y1) / 2.0;
                let lines = f64::from(m.block_min_coord)..f64::from(m.block_max_coord);
                assert!(lines.contains(&middle), "rtl {rtl}: {at} at {middle}");
                (area.selection().map(|(_, at)| at), end)
            };
            assert_eq!(ends(0), (Some(0), Some(first.len())), "before the newline");
            assert_eq!(ends(empty), (Some(empty), Some(empty)), "an empty line");
            assert_eq!(ends(third), (Some(third), Some(text.len())));
        }
    }

    #[test]
    fn a_word_is_deleted_before_and_after_the_caret() {
        let mut cx = TextContext::default();
        let cx = &mut cx;
        let mut after = |text: &str, at: usize, back: bool| {
            let mut field = field_at(cx, text, false, at);
            field.delete_word(cx, back);
            (field.text(), field.selection().map(|(_, at)| at))
        };
        assert_eq!(
            after("hello brave you", 11, true),
            ("hello  you".into(), Some(6))
        );
        assert_eq!(
            after("hello brave you", 8, true),
            ("hello ave you".into(), Some(6))
        );
        assert_eq!(
            after("hello brave you", 6, false),
            ("hello you".into(), Some(6))
        );
        assert_eq!(after("hello", 0, true), ("hello".into(), Some(0)));
        assert_eq!(after("hello", 5, false), ("hello".into(), Some(5)));
        assert_eq!(after("", 0, true), (String::new(), Some(0)));
        // A last word of one character goes alone.
        assert_eq!(after("a b", 3, true), ("a ".into(), Some(2)));
        assert_eq!(after("a", 1, true), (String::new(), Some(0)));

        let mut field = field_at(cx, "hello brave you", false, 0);
        field.select_bytes(cx, 3, 15);
        field.delete_word(cx, true);
        assert_eq!(field.text(), "hel", "a selection is deleted, and no more");
    }

    #[test]
    fn undo_takes_back_an_edit_at_a_time_and_redo_does_it_again() {
        let mut cx = TextContext::default();
        let cx = &mut cx;
        let mut field = TextField::new("Name", "ab", 15.0, false);
        assert!(!field.undo(cx), "nothing to take back");
        field.move_to_end(cx);
        for c in [" ", "c", "d", " ", "e", "f"] {
            field.insert(cx, c);
        }
        assert_eq!(field.text(), "ab cd ef");
        // Typed in one go, a word goes with the spaces after it.
        assert!(field.undo(cx));
        assert_eq!(field.text(), "ab cd ");
        assert!(field.undo(cx));
        assert_eq!(field.text(), "ab ");
        assert!(field.undo(cx));
        assert_eq!(
            (field.text().as_str(), field.selection()),
            ("ab", Some((2, 2)))
        );
        assert!(!field.undo(cx));
        for text in ["ab ", "ab cd ", "ab cd ef"] {
            assert!(field.redo(cx));
            assert_eq!(field.text(), text);
        }
        assert!(!field.redo(cx));

        // A replaced selection comes back selected, and a new edit leaves nothing to do again.
        field.select_bytes(cx, 0, 5);
        field.insert(cx, "x");
        assert_eq!(field.text(), "x ef");
        assert!(field.undo(cx));
        assert_eq!(field.selection(), Some((0, 5)));
        field.backspace(cx);
        assert_eq!(field.text(), " ef");
        assert!(!field.redo(cx));
        assert!(field.undo(cx));
        assert_eq!(field.text(), "ab cd ef");

        // A key that deletes nothing is no edit.
        field.select_bytes(cx, 0, 0);
        field.backspace(cx);
        field.delete_word(cx, true);
        assert!(field.redo(cx), "what was taken back is still there to do");
        assert_eq!(field.text(), " ef");

        // A text the application sets is a new start.
        field.set_text("new");
        assert!(!field.undo(cx) && !field.redo(cx));
        assert_eq!(field.text(), "new");
    }

    #[test]
    fn undo_goes_back_before_what_an_input_method_composed() {
        let mut cx = TextContext::default();
        let cx = &mut cx;
        let mut field = TextField::new("Name", "abc", 15.0, false);
        // The composition replaced the selection.
        field.select_bytes(cx, 1, 3);
        field.compose(cx, "n", Some((1, 1)));
        assert!(!field.undo(cx) && !field.redo(cx), "not while it composes");
        field.compose(cx, "ni", Some((2, 2)));
        field.commit(cx, "你");
        assert_eq!(field.text(), "a你");
        assert!(field.undo(cx));
        assert_eq!(
            (field.text().as_str(), field.selection()),
            ("abc", Some((1, 3)))
        );
        // One called off leaves the selection deleted, which undo brings back.
        field.compose(cx, "n", None);
        field.compose(cx, "", None);
        assert_eq!(field.text(), "a");
        assert!(field.undo(cx));
        assert_eq!(field.text(), "abc");
    }

    #[test]
    fn a_field_takes_back_a_bounded_number_of_edits() {
        let mut cx = TextContext::default();
        let cx = &mut cx;
        let mut field = TextField::new("Name", "", 15.0, false);
        for _ in 0..History::MOST + 5 {
            field.insert(cx, "ab");
        }
        assert_eq!(field.history.undo.len(), History::MOST);
        while field.undo(cx) {}
        assert_eq!(field.text(), "ab".repeat(5));
        assert_eq!(field.history.redo.len(), History::MOST);
    }

    #[test]
    fn a_private_field_keeps_no_edit_to_take_back() {
        let mut cx = TextContext::default();
        let cx = &mut cx;
        let fields = [
            TextField::password("Password", 15.0, false),
            TextField::trusted_password("Password", 15.0, false),
            TextField::typed("Answer", 15.0, false),
        ];
        for mut field in fields {
            field.insert(cx, "a secret");
            field.backspace(cx);
            field.delete_word(cx, true);
            field.compose(cx, "x", None);
            field.commit(cx, "more");
            let held = |field: &TextField| {
                let history = &field.history;
                !history.undo.is_empty() || !history.redo.is_empty() || history.composed.is_some()
            };
            assert!(!held(&field), "{}", field.name);
            let text = field.text();
            assert!(!field.undo(cx) && !field.redo(cx));
            assert_eq!(field.text(), text);
            assert!(!held(&field));
        }
    }

    #[test]
    fn a_password_is_one_word_to_a_step_and_a_deletion() {
        let mut cx = TextContext::default();
        let cx = &mut cx;
        let at = |chars: usize| chars * MASK.len_utf8();
        let text = "one two-three";
        let len = at(text.len());
        for trusted in [false, true] {
            for rtl in [false, true] {
                let field = |cx: &mut TextContext| {
                    let mut field = if trusted {
                        TextField::trusted_password("Password", 15.0, rtl)
                    } else {
                        TextField::password("Password", 15.0, rtl)
                    };
                    field.insert(cx, text);
                    field.select_bytes(cx, at(6), at(6));
                    field
                };
                let (left, right) = if rtl { (len, 0) } else { (0, len) };
                let steps = [
                    (Step::WordLeft, left),
                    (Step::WordRight, right),
                    (Step::LineStart, 0),
                    (Step::LineEnd, len),
                    (Step::TextStart, 0),
                    (Step::TextEnd, len),
                ];
                for (step, to) in steps {
                    let mut moved = field(cx);
                    moved.step(cx, step, false);
                    assert_eq!(moved.selection(), Some((to, to)), "{step:?} {rtl}");
                    let mut selected = field(cx);
                    selected.step(cx, step, true);
                    // A trusted field keeps no selection.
                    let anchor = if trusted { to } else { at(6) };
                    assert_eq!(selected.selection(), Some((anchor, to)), "{step:?} {rtl}");
                    assert_eq!(selected.selected_text(), None, "nothing to copy");
                }
                let mut before = field(cx);
                before.delete_word(cx, true);
                assert_eq!(before.password_text(), Some("o-three"));
                assert_eq!(before.text().chars().count(), 7);
                assert_eq!(before.selection(), Some((0, 0)));
                let mut after = field(cx);
                after.delete_word(cx, false);
                assert_eq!(after.password_text(), Some("one tw"));
                assert_eq!(after.selection(), Some((at(6), at(6))));
                after.delete_word(cx, false);
                assert_eq!(after.password_text(), Some("one tw"), "nothing after");
            }
        }
        // A plain one's selection is deleted, and no more.
        let mut field = TextField::password("Password", 15.0, false);
        field.insert(cx, text);
        field.select_bytes(cx, at(1), at(3));
        field.delete_word(cx, true);
        assert_eq!(field.password_text(), Some("o two-three"));
    }

    /// The first family of the sans-serif family layouts are set in.
    fn first_sans(cx: &mut TextContext) -> Option<String> {
        let collection = &mut cx.fonts.collection;
        let first = collection.generic_families(GenericFamily::SansSerif).next();
        first
            .and_then(|id| collection.family_name(id))
            .map(str::to_owned)
    }

    #[test]
    fn a_family_leads_the_sans_serif_until_it_is_taken_away() {
        let mut cx = TextContext::default();
        let latin = first_sans(&mut cx);
        // Any family of the system other than the Latin one, by the name its id gives back: a
        // name such as "Noto Sans Arabic SemCond ExtLt" finds the id of "Noto Sans Arabic".
        let collection = &mut cx.fonts.collection;
        let names: Vec<String> = collection.family_names().map(str::to_owned).collect();
        let ids: Vec<_> = names
            .iter()
            .filter_map(|name| collection.family_id(name))
            .collect();
        let other = ids
            .into_iter()
            .filter_map(|id| collection.family_name(id).map(str::to_owned))
            .find(|name| Some(name) != latin.as_ref())
            .expect("a second font family");
        cx.set_family(Some(&other));
        assert_eq!(first_sans(&mut cx), Some(other));
        cx.set_family(None);
        assert_eq!(first_sans(&mut cx), latin);
        cx.set_family(Some("No Such Family Anywhere"));
        assert_eq!(first_sans(&mut cx), latin, "a missing family is skipped");
    }
}
