//! Translations for Athanor's own programs.
//!
//! The format is gettext's: translators work on `.po` files with the tools they know,
//! and packages ship `.mo` catalogs under `/usr/share/locale`. The *reader* is ours, in
//! safe Rust with no dependency, for three reasons (doc_shell.md, SH13; decision of
//! 2026-09-19):
//!
//! - the greeter handles the password: no C FFI and no process-global
//!   `setlocale`/`textdomain` state in that process;
//! - glibc's gettext translates only when the system locale is installed, so it is
//!   silently English inside a sandbox or a test container that lacks the locale;
//! - it is toolkit-agnostic logic (SH4), usable by a surface and by a notifier alike.
//!
//! GTK's own strings keep going through the system's gettext, untouched.
//!
//! Two answers come from glibc instead: [`first_weekday`], the first day of the week of the
//! time locale, and [`decimal_point`], of the numeric locale, each read through a locale object
//! of its own, never through `setlocale`.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};

/// Where packages install catalogs.
pub const LOCALE_DIR: &str = "/usr/share/locale";
/// A catalog file to load instead of looking one up. For the test rig, where German and
/// the right-to-left pseudo-language are catalogs of the test, not of the product.
pub const OVERRIDE_VARIABLE: &str = "ATHANOR_I18N_CATALOG";

const SYSTEM_LOCALE_FILE: &str = "/etc/locale.conf";
const MAGIC: u32 = 0x9504_12de;
const CONTEXT_SEPARATOR: char = '\u{4}';
/// Languages written right to left. The direction comes from the language of the
/// catalog in use, never from a process-wide locale.
const RTL_LANGUAGES: [&str; 9] = ["ar", "ckb", "fa", "he", "ps", "sd", "ug", "ur", "yi"];

/// The locale category a catalog lookup follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    /// `LC_MESSAGES`, the language of the program's own text (`LANGUAGE`, `LC_ALL`,
    /// `LC_MESSAGES`, `LANG`).
    Messages,
    /// `LC_TIME`, the locale of dates and times (`LC_ALL`, `LC_TIME`, `LANG`).
    Time,
}
/// glibc's `_NL_TIME_FIRST_WEEKDAY`, `_NL_ITEM(LC_TIME, 104)` in `<langinfo.h>`, which the libc
/// crate does not export.
const NL_TIME_FIRST_WEEKDAY: libc::nl_item = (libc::LC_TIME << 16) | 104;
/// glibc's `_NL_TIME_WEEK_1STDAY`, `_NL_ITEM(LC_TIME, 102)`: the week's origin, a date written
/// as the number `YYYYMMDD`, from which [`NL_TIME_FIRST_WEEKDAY`] counts.
const NL_TIME_WEEK_1STDAY: libc::nl_item = (libc::LC_TIME << 16) | 102;
/// The week origins GTK's calendar knows: 30 November 1997, a Sunday, and 1 December 1997, a
/// Monday.
const ORIGIN_SUNDAY: u32 = 19_971_130;
const ORIGIN_MONDAY: u32 = 19_971_201;
/// The first weekday when the time locale cannot be read: Sunday, the C locale's, 0 as
/// [`first_weekday`] counts.
pub const DEFAULT_FIRST_WEEKDAY: u8 = 0;
/// The decimal point when the numeric locale cannot be read: the C locale's.
pub const DEFAULT_DECIMAL_POINT: char = '.';

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a `.mo` file, or one cut short.
    Malformed(&'static str),
    /// A revision whose major number is not 0.
    UnsupportedRevision(u32),
    /// Only UTF-8 catalogs are read; `msgfmt` is told to write nothing else.
    NotUtf8,
    /// A `Plural-Forms` rule that is not in [`PluralRule`]'s table. [`Catalog::parse`] does
    /// not fail with it: such a catalog is read without plurals.
    UnknownPluralRule(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(what) => write!(f, "malformed catalog: {what}"),
            Self::UnsupportedRevision(revision) => {
                write!(f, "unsupported catalog revision {revision:#x}")
            }
            Self::NotUtf8 => write!(f, "the catalog is not UTF-8"),
            Self::UnknownPluralRule(rule) => write!(f, "unknown plural rule: {rule}"),
        }
    }
}

impl std::error::Error for Error {}

/// The plural rules of the languages Athanor ships or tests, by their canonical
/// `Plural-Forms` expression. A table, not an expression evaluator: a catalog is data
/// read in the process that handles the password, and an evaluator is a parser and an
/// interpreter to get wrong there. A new language adds one line and one test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluralRule {
    /// `nplurals=1; plural=0` (Japanese, Chinese, ...).
    One,
    /// `nplurals=2; plural=(n != 1)` (English, Italian, German, Spanish, ...).
    NotOne,
    /// `nplurals=2; plural=(n > 1)` (French, Brazilian Portuguese).
    MoreThanOne,
    /// Arabic's six forms.
    Arabic,
}

impl PluralRule {
    fn parse(header: &str) -> Result<Self, Error> {
        let compact: String = header.chars().filter(|c| !c.is_whitespace()).collect();
        let compact = compact.trim_end_matches(';');
        Ok(match compact {
            "nplurals=1;plural=0" => Self::One,
            "nplurals=2;plural=(n!=1)" | "nplurals=2;plural=n!=1" => Self::NotOne,
            "nplurals=2;plural=(n>1)" | "nplurals=2;plural=n>1" => Self::MoreThanOne,
            "nplurals=6;plural=(n==0?0:n==1?1:n==2?2:n%100>=3&&n%100<=10?3:n%100>=11?4:5)"
            | "nplurals=6;plural=n==0?0:n==1?1:n==2?2:n%100>=3&&n%100<=10?3:n%100>=11?4:5" => {
                Self::Arabic
            }
            other => return Err(Error::UnknownPluralRule(other.to_string())),
        })
    }

    /// The index of the form for `n`.
    pub fn index(self, n: u64) -> usize {
        match self {
            Self::One => 0,
            Self::NotOne => usize::from(n != 1),
            Self::MoreThanOne => usize::from(n > 1),
            Self::Arabic => match (n, n % 100) {
                (0, _) => 0,
                (1, _) => 1,
                (2, _) => 2,
                (_, 3..=10) => 3,
                (_, 11..) => 4,
                _ => 5,
            },
        }
    }
}

/// One language's translations. An empty catalog returns every message id unchanged,
/// which is English.
#[derive(Debug)]
pub struct Catalog {
    /// Key: `msgid`, or `msgctxt` + EOT + `msgid`. Value: the plural forms, one for a
    /// message without a plural.
    messages: HashMap<String, Vec<String>>,
    /// `None` for a catalog whose `Plural-Forms` rule is not in [`PluralRule`]'s table.
    plural: Option<PluralRule>,
    language: Option<String>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self::empty()
    }
}

impl Catalog {
    pub fn empty() -> Self {
        Self {
            messages: HashMap::new(),
            plural: Some(PluralRule::NotOne),
            language: None,
        }
    }

    /// Parses a `.mo` file of either byte order. Every offset is bounds-checked: a
    /// truncated or hostile file is an error, never a panic. A `Plural-Forms` rule that is
    /// not in [`PluralRule`]'s table does not reject the catalog: [`Catalog::tr`] and
    /// [`Catalog::tr_c`] translate, and [`Catalog::tr_n`] gives the English singular for 1
    /// and the English plural otherwise, for that catalog only.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let word_at = |offset: usize, big_endian: bool| -> Result<u32, Error> {
            let raw: [u8; 4] = bytes
                .get(
                    offset
                        ..offset
                            .checked_add(4)
                            .ok_or(Error::Malformed("offset overflow"))?,
                )
                .and_then(|slice| slice.try_into().ok())
                .ok_or(Error::Malformed("truncated"))?;
            Ok(if big_endian {
                u32::from_be_bytes(raw)
            } else {
                u32::from_le_bytes(raw)
            })
        };
        let big_endian = match (word_at(0, false)?, word_at(0, true)?) {
            (MAGIC, _) => false,
            (_, MAGIC) => true,
            _ => return Err(Error::Malformed("not a .mo file")),
        };
        let word = |offset: usize| word_at(offset, big_endian).map(|value| value as usize);

        let revision = word_at(4, big_endian)?;
        if revision >> 16 != 0 {
            return Err(Error::UnsupportedRevision(revision));
        }
        let (count, originals, translations) = (word(8)?, word(12)?, word(16)?);

        let text = |table: usize, index: usize| -> Result<&str, Error> {
            let entry = index
                .checked_mul(8)
                .and_then(|offset| offset.checked_add(table))
                .ok_or(Error::Malformed("table overflow"))?;
            let (length, start) = (word(entry)?, word(entry + 4)?);
            let end = start
                .checked_add(length)
                .ok_or(Error::Malformed("string overflow"))?;
            let raw = bytes
                .get(start..end)
                .ok_or(Error::Malformed("string out of bounds"))?;
            std::str::from_utf8(raw).map_err(|_| Error::NotUtf8)
        };

        let mut catalog = Self::empty();
        for index in 0..count {
            let original = text(originals, index)?;
            let translation = text(translations, index)?;
            if original.is_empty() {
                catalog.read_header(translation)?;
                continue;
            }
            // A plural entry stores "msgid NUL msgid_plural"; the key is the singular.
            let key = original.split('\0').next().unwrap_or(original);
            catalog.messages.insert(
                key.to_string(),
                translation.split('\0').map(str::to_string).collect(),
            );
        }
        Ok(catalog)
    }

    fn read_header(&mut self, header: &str) -> Result<(), Error> {
        for line in header.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "content-type" => {
                    let charset = value.rsplit("charset=").next().unwrap_or("");
                    if !charset.eq_ignore_ascii_case("utf-8") {
                        return Err(Error::NotUtf8);
                    }
                }
                "plural-forms" => self.plural = PluralRule::parse(value).ok(),
                "language" if !value.is_empty() => self.language = Some(value.to_string()),
                _ => {}
            }
        }
        Ok(())
    }

    /// The catalog of `domain` for the first language of `languages` that has one under
    /// `locale_dir`. A catalog that exists and cannot be read is an error, not a reason
    /// to fall through silently to the next language.
    pub fn find(
        locale_dir: &Path,
        domain: &str,
        languages: &[String],
    ) -> Result<Self, (PathBuf, Error)> {
        Self::find_existing(locale_dir, domain, languages).map(Option::unwrap_or_default)
    }

    fn find_existing(
        locale_dir: &Path,
        domain: &str,
        languages: &[String],
    ) -> Result<Option<Self>, (PathBuf, Error)> {
        for language in languages {
            let path = locale_dir
                .join(language)
                .join("LC_MESSAGES")
                .join(format!("{domain}.mo"));
            if let Ok(bytes) = std::fs::read(&path) {
                let mut catalog = Self::parse(&bytes).map_err(|error| (path, error))?;
                catalog.language.get_or_insert_with(|| language.clone());
                return Ok(Some(catalog));
            }
        }
        Ok(None)
    }

    /// What a program calls at start: the override file when [`OVERRIDE_VARIABLE`] names
    /// one, otherwise the catalog for the language of the environment, of
    /// `/etc/locale.conf`, or none. The error says which file was unreadable; the caller
    /// logs it and carries on in English with [`Catalog::empty`].
    pub fn load(domain: &str) -> Result<Self, (PathBuf, Error)> {
        Self::for_category(domain, Category::Messages)
    }

    /// Loads the catalog of `domain` for `category` (`Category::Messages` or
    /// `Category::Time`), honouring [`OVERRIDE_VARIABLE`] first. When `category` is
    /// [`Category::Time`] and no catalog exists for the `LC_TIME` locale, it falls back
    /// to the messages catalog (unless `LC_TIME` is `C` or `POSIX`, which stay untranslated).
    pub fn for_category(domain: &str, category: Category) -> Result<Self, (PathBuf, Error)> {
        if let Some(path) = std::env::var_os(OVERRIDE_VARIABLE).filter(|value| !value.is_empty()) {
            let path = PathBuf::from(path);
            let bytes = std::fs::read(&path)
                .map_err(|_| (path.clone(), Error::Malformed("unreadable override file")))?;
            return Self::parse(&bytes).map_err(|error| (path, error));
        }
        let system = std::fs::read_to_string(SYSTEM_LOCALE_FILE).ok();
        Self::find_for_category(
            Path::new(LOCALE_DIR),
            domain,
            |name| std::env::var(name).ok(),
            system.as_deref(),
            category,
        )
    }

    fn find_for_category(
        locale_dir: &Path,
        domain: &str,
        env: impl Fn(&str) -> Option<String>,
        system_locale_conf: Option<&str>,
        category: Category,
    ) -> Result<Self, (PathBuf, Error)> {
        match category {
            Category::Messages => {
                let langs = languages(&env, system_locale_conf);
                Self::find(locale_dir, domain, &langs)
            }
            Category::Time => {
                let time_langs = time_languages(&env, system_locale_conf);
                if time_langs.is_empty() {
                    return Ok(Self::empty());
                }
                if let Some(catalog) = Self::find_existing(locale_dir, domain, &time_langs)? {
                    return Ok(catalog);
                }
                let msg_langs = languages(&env, system_locale_conf);
                Self::find(locale_dir, domain, &msg_langs)
            }
        }
    }

    pub fn tr<'a>(&'a self, msgid: &'a str) -> &'a str {
        self.form(msgid, 0).unwrap_or(msgid)
    }

    /// The plural form for `n`; with no known plural rule, `msgid` for 1 and `msgid_plural`.
    pub fn tr_n<'a>(&'a self, msgid: &'a str, msgid_plural: &'a str, n: u64) -> &'a str {
        match self.plural.and_then(|rule| self.form(msgid, rule.index(n))) {
            Some(translated) => translated,
            None if n == 1 => msgid,
            None => msgid_plural,
        }
    }

    /// A message with a context (`msgctxt`), for a word that translates differently in
    /// two places.
    pub fn tr_c<'a>(&'a self, context: &str, msgid: &'a str) -> &'a str {
        let key = format!("{context}{CONTEXT_SEPARATOR}{msgid}");
        // The borrow of `key` ends here; the result borrows from `self` or `msgid`.
        match self.messages.get(&key).and_then(|forms| forms.first()) {
            Some(translated) if !translated.is_empty() => translated,
            _ => msgid,
        }
    }

    fn form(&self, msgid: &str, index: usize) -> Option<&str> {
        let forms = self.messages.get(msgid)?;
        forms
            .get(index)
            .map(String::as_str)
            .filter(|text| !text.is_empty())
    }

    /// The language of the catalog in use; `None` for the untranslated English.
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// Whether the language in use is written right to left.
    pub fn is_rtl(&self) -> bool {
        self.language()
            .map(primary_language)
            .is_some_and(|language| RTL_LANGUAGES.contains(&language))
    }
}

/// Whether the program of `domain` is drawn right to left: by the language of the catalog
/// [`Catalog::load`] gives it, the override included, the rule of [`Catalog::is_rtl`]. Every
/// program settles its direction here, with its own domain, and none calls
/// [`Catalog::is_rtl`] itself (`verify.py i18n-direction`), so two programs never disagree.
/// A catalog that cannot be read is the error of [`Catalog::load`]: the caller logs it and,
/// as the program does with no catalog, draws English, left to right. Sulphur's workspace
/// slide settles its direction by the bar's domain, so the slide and the bar's strip follow
/// the same catalog.
pub fn is_rtl(domain: &str) -> Result<bool, (PathBuf, Error)> {
    Catalog::load(domain).map(|catalog| catalog.is_rtl())
}

fn primary_language(locale: &str) -> &str {
    locale.split(['_', '.', '@']).next().unwrap_or(locale)
}

fn system_locale_var(system_locale_conf: Option<&str>, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    system_locale_conf?.lines().find_map(|line| {
        let value = line.trim().strip_prefix(&prefix)?;
        let value = value.trim_matches('"');
        (!value.is_empty()).then(|| value.to_string())
    })
}

/// Whether `name` is a locale name as glibc forms a catalog directory from it: a language of two
/// or three ASCII letters, then optionally `_` and a territory of two or three ASCII letters or
/// digits (`it`, `it_IT`, `pt_BR`, `es_419`). Anything else names no catalog: a name from the
/// environment is joined to the locale directory, and an absolute path or `..` would leave it.
fn is_language_name(name: &str) -> bool {
    let (language, territory) = match name.split_once('_') {
        Some((language, territory)) => (language, Some(territory)),
        None => (name, None),
    };
    (2..=3).contains(&language.len())
        && language.bytes().all(|b| b.is_ascii_alphabetic())
        && territory.is_none_or(|territory| {
            (2..=3).contains(&territory.len())
                && territory.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

fn push_expanded(locale: &str, out: &mut Vec<String>) {
    let base = locale.split(['.', '@']).next().unwrap_or("");
    // Skipped as a language with no catalog is: `C` and `POSIX` are handled by the callers.
    if !is_language_name(base) {
        return;
    }
    if !out.iter().any(|existing| existing == base) {
        out.push(base.to_string());
    }
    let primary = primary_language(base);
    if primary != base && !out.iter().any(|existing| existing == primary) {
        out.push(primary.to_string());
    }
}

/// The catalog directories to try for `LC_MESSAGES`, most specific first: `it_IT.UTF-8@euro`
/// gives `["it_IT", "it"]`. Follows glibc's order:
///
/// 1. `LANGUAGE`, a colon-separated priority list, when the effective `LC_MESSAGES` locale
///    (`LC_ALL`, `LC_MESSAGES`, `LANG` in the environment, else `LANG` in `/etc/locale.conf`)
///    is neither `C`, `POSIX`, nor unset.
/// 2. Otherwise the effective `LC_MESSAGES` locale.
///
/// `C` and `POSIX` mean untranslated.
pub fn languages(
    env: impl Fn(&str) -> Option<String>,
    system_locale_conf: Option<&str>,
) -> Vec<String> {
    let from_env = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|name| env(name).filter(|value| !value.is_empty()));
    let Some(locale) = from_env.or_else(|| system_locale_var(system_locale_conf, "LANG")) else {
        return Vec::new();
    };
    let base = locale.split(['.', '@']).next().unwrap_or("");
    if base.is_empty() || base == "C" || base == "POSIX" {
        return Vec::new();
    }
    if let Some(list) = env("LANGUAGE").filter(|value| !value.is_empty()) {
        let mut found = Vec::new();
        let mut saw_entry = false;
        for entry in list.split(':') {
            let entry_base = entry.split(['.', '@']).next().unwrap_or("");
            if entry_base.is_empty() {
                continue;
            }
            saw_entry = true;
            if entry_base == "C" || entry_base == "POSIX" {
                break;
            }
            push_expanded(entry, &mut found);
        }
        if saw_entry {
            return found;
        }
    }
    let mut found = Vec::new();
    push_expanded(&locale, &mut found);
    found
}

/// The catalog directories to try for `LC_TIME`, most specific first. Reads the first
/// non-empty of `LC_ALL`, `LC_TIME`, `LANG` in the environment, else `LC_TIME` or `LANG`
/// in `/etc/locale.conf`. `LANGUAGE` is not consulted, and `C` or `POSIX` mean untranslated.
pub fn time_languages(
    env: impl Fn(&str) -> Option<String>,
    system_locale_conf: Option<&str>,
) -> Vec<String> {
    let from_env = ["LC_ALL", "LC_TIME", "LANG"]
        .into_iter()
        .find_map(|name| env(name).filter(|value| !value.is_empty()));
    let Some(locale) = from_env
        .or_else(|| system_locale_var(system_locale_conf, "LC_TIME"))
        .or_else(|| system_locale_var(system_locale_conf, "LANG"))
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    push_expanded(&locale, &mut found);
    found
}

/// The first day of the week of the time locale the environment names (`LC_ALL`, `LC_TIME`,
/// `LANG`), 0 for Sunday to 6 for Saturday, as GTK's calendar reads it. A locale glibc cannot
/// load, or an answer that is not a day, gives [`DEFAULT_FIRST_WEEKDAY`], with the reason on
/// standard error.
pub fn first_weekday() -> u8 {
    match first_weekday_of(c"") {
        Ok(day) => day,
        Err(error) => {
            eprintln!(
                "athanor-i18n: cannot read the first weekday of the time locale ({error}); Sunday is used"
            );
            DEFAULT_FIRST_WEEKDAY
        }
    }
}

/// The decimal point of the numeric locale the environment names (`LC_ALL`, `LC_NUMERIC`,
/// `LANG`). A locale glibc cannot load, or an answer that is no character, gives
/// [`DEFAULT_DECIMAL_POINT`], with the reason on standard error.
pub fn decimal_point() -> char {
    match decimal_point_of(c"") {
        Ok(point) => point,
        Err(error) => {
            eprintln!(
                "athanor-i18n: cannot read the decimal point of the numeric locale ({error}); a full stop is used"
            );
            DEFAULT_DECIMAL_POINT
        }
    }
}

/// The decimal point of the numeric locale `name`, `""` for the one the environment names.
fn decimal_point_of(name: &CStr) -> std::io::Result<char> {
    // SAFETY: `name` is a NUL-terminated string that outlives the call, and a null base asks
    // newlocale for a new locale object, so no other object is changed or freed. A null result
    // returns before any other call, with errno still newlocale's. Otherwise the object stays
    // valid until the freelocale below, the only path out once it exists: nl_langinfo_l only
    // reads it, and the NUL-terminated string its answer points to, data of that object, is
    // copied before the object is freed, so no pointer into it outlives it. No process-global
    // locale is touched. One block for the object's whole life, as in `first_weekday_of`.
    #[allow(unsafe_code, clippy::multiple_unsafe_ops_per_block)]
    let answer = unsafe {
        let locale = libc::newlocale(libc::LC_NUMERIC_MASK, name.as_ptr(), std::ptr::null_mut());
        if locale.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let item = libc::nl_langinfo_l(libc::RADIXCHAR, locale);
        let point = (!item.is_null()).then(|| CStr::from_ptr(item).to_owned());
        libc::freelocale(locale);
        point
    };
    answer
        .as_deref()
        .and_then(|point| point.to_str().ok())
        .and_then(|point| point.chars().next())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "glibc gave no decimal point",
            )
        })
}

/// Makes the calling thread format times in the time locale the environment names (`LC_ALL`,
/// `LC_TIME`, `LANG`), as a GTK program's start did for its whole process with `setlocale`:
/// GLib's `g_date_time_format` reads the names of the months and days, `%X` and `%p` through
/// `nl_langinfo`, which follows the thread's locale. Only the time category changes; the
/// thread's other categories stay "C", as the process's, and no process-global locale is
/// touched. Called once, on the thread that formats dates; on an error the thread keeps the
/// locale it had.
pub fn use_time_locale() -> std::io::Result<()> {
    use_time_locale_of(c"")
}

/// [`use_time_locale`] with text also collated as the locale `name` has it, `""` for the one the
/// environment names: GLib's collation keys follow the thread's locale, so that an accented
/// letter sorts beside its plain one, not after Z.
pub fn use_time_and_collation_locale(name: &CStr) -> std::io::Result<()> {
    let categories = libc::LC_TIME_MASK | libc::LC_COLLATE_MASK | libc::LC_CTYPE_MASK;
    use_locale_of(categories, name)
}

/// [`use_time_locale`] with the time locale `name`, `""` for the one the environment names.
fn use_time_locale_of(name: &CStr) -> std::io::Result<()> {
    use_locale_of(libc::LC_TIME_MASK, name)
}

/// The calling thread's locale has `categories` from the locale `name`, the others "C".
fn use_locale_of(categories: libc::c_int, name: &CStr) -> std::io::Result<()> {
    // SAFETY: `name` is a NUL-terminated string that outlives the call, and a null base asks
    // newlocale for a new object whose other categories are "C", so no other object is changed.
    // A null result returns before any other call, with errno still newlocale's. uselocale
    // makes the object the calling thread's locale only; it is never freed, as the thread uses
    // it until the thread ends, and the locale uselocale returns is not freed either, as it may
    // be the global one. A failed uselocale leaves the thread's locale as it was, and the new
    // object, used by no thread, is freed. One block for the object's whole life, as in
    // `first_weekday_of`.
    #[allow(unsafe_code, clippy::multiple_unsafe_ops_per_block)]
    let used = unsafe {
        let locale = libc::newlocale(categories, name.as_ptr(), std::ptr::null_mut());
        if locale.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let used = !libc::uselocale(locale).is_null();
        if !used {
            libc::freelocale(locale);
        }
        used
    };
    if used {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// The first weekday of the time locale `name`, `""` for the one the environment names.
fn first_weekday_of(name: &CStr) -> std::io::Result<u8> {
    // SAFETY: `name` is a NUL-terminated string that outlives the call, and a null base asks
    // newlocale for a new locale object, so no other object is changed or freed. A null result
    // returns before any other call, with errno still newlocale's. Otherwise the object stays
    // valid until the freelocale below, the only path out once it exists: nl_langinfo_l only
    // reads it, and the byte its answer points to, data of that object, is copied before the
    // object is freed, so no pointer into it outlives it. No process-global locale is touched.
    // One block for the six operations, by the maintainer's decision of 2026-11-15: the
    // object's whole life, from newlocale to freelocale, is read in one place. The week's
    // origin is a number, not a string: glibc returns it in the bits of the pointer, as a
    // `union { const char *string; unsigned int word; }` that GTK's calendar reads through
    // `word`, so it is read the same way and never dereferenced.
    #[allow(unsafe_code, clippy::multiple_unsafe_ops_per_block)]
    let answer = unsafe {
        let locale = libc::newlocale(libc::LC_TIME_MASK, name.as_ptr(), std::ptr::null_mut());
        if locale.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let item = libc::nl_langinfo_l(NL_TIME_FIRST_WEEKDAY, locale);
        let day = if item.is_null() {
            None
        } else {
            Some(*item as u8)
        };
        let origin = LangInfo {
            string: libc::nl_langinfo_l(NL_TIME_WEEK_1STDAY, locale),
        }
        .word;
        libc::freelocale(locale);
        day.map(|day| (origin, day))
    };
    match answer {
        Some((origin, day)) => week_start(origin, day),
        None => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "glibc gave no first weekday",
        )),
    }
}

/// `format`, a strftime(3) pattern, of the time `seconds` after the epoch in the local time zone
/// (`TZ`, else `/etc/localtime`), with the names of the days and months of the calling thread's
/// time locale ([`use_time_locale`]): what GLib's `g_date_time_format` gave a GTK program that
/// set its process locale. `None` when the time cannot be broken down, or the text is empty, holds
/// a NUL, is not UTF-8 or is longer than [`TIME_TEXT_MAX`] bytes.
pub fn local_time_text(seconds: i64, format: &str) -> Option<String> {
    time_text(seconds, format, true)
}

/// [`local_time_text`] in UTC, which no setting of the machine changes: for tests.
pub fn utc_time_text(seconds: i64, format: &str) -> Option<String> {
    time_text(seconds, format, false)
}

/// The longest text [`local_time_text`] gives, in bytes.
pub const TIME_TEXT_MAX: usize = 256;

/// Where the image installs the list of languages Athanor's own surfaces are translated into,
/// one language code per line (`LINGUAS`, doc_languages.md LN16).
pub const SHIPPED_LANGUAGES_FILE: &str = "/usr/share/athanor/i18n/LINGUAS";

/// A language the person may choose, as `locale -a` names it, and whether Athanor's own
/// surfaces are translated into it (doc_languages.md LN4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offered {
    /// The locale, as `locale -a` prints it, for example `it_IT.utf8`.
    pub locale: String,
    /// True when the language of the locale is in the shipped list: "Complete". False is
    /// "Partial translation".
    pub complete: bool,
}

/// The language codes of a `LINGUAS` text: one per line, blank lines and `#` comments skipped.
pub fn parse_linguas(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.split('#').next().unwrap_or("").trim())
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The languages Athanor's own surfaces are translated into, from [`SHIPPED_LANGUAGES_FILE`].
pub fn shipped_languages() -> std::io::Result<Vec<String>> {
    std::fs::read_to_string(SHIPPED_LANGUAGES_FILE).map(|text| parse_linguas(&text))
}

/// Whether `shipped` lists the locale `name`: by its language (`pt` lists every `pt_*`) or by its
/// language and territory (`pt_BR` lists `pt_BR` alone), the codeset and the modifier left out.
fn is_shipped(name: &str, shipped: &[String]) -> bool {
    let stem = name.split(['.', '@']).next().unwrap_or("");
    let language = stem.split('_').next().unwrap_or("");
    shipped.iter().any(|code| code == stem || code == language)
}

/// The UTF-8 locales of `locale -a` output, each marked complete when `shipped` lists it (a
/// language such as `pt`, or a full code such as `pt_BR`); complete ones first, each group sorted by name. A
/// locale that is not UTF-8, and the `C` and `POSIX` locales, are left out.
pub fn offered_from(locale_list: &str, shipped: &[String]) -> Vec<Offered> {
    let mut offered: Vec<Offered> = locale_list
        .lines()
        .map(str::trim)
        .filter(|name| {
            let lower = name.to_ascii_lowercase();
            let utf8 = lower.ends_with(".utf8") || lower.ends_with(".utf-8");
            utf8 && !matches!(lower.split('.').next(), Some("c" | "posix"))
        })
        .map(|name| Offered {
            complete: is_shipped(name, shipped),
            locale: name.to_owned(),
        })
        .collect();
    offered.sort_by(|a, b| {
        b.complete
            .cmp(&a.complete)
            .then_with(|| a.locale.cmp(&b.locale))
    });
    offered.dedup();
    offered
}

/// What [`offered_languages`] found.
#[derive(Debug)]
pub struct Languages {
    /// The languages to offer.
    pub offered: Vec<Offered>,
    /// Why `LINGUAS` could not be read, when it exists but is unreadable: every language is then
    /// partial, and the caller reports it. A `LINGUAS` that is absent is not an error.
    pub linguas: Option<std::io::Error>,
}

/// The languages to offer, from `locale -a` and [`shipped_languages`] (doc_languages.md LN4). A
/// `LINGUAS` that is missing or unreadable leaves every language partial: the list is still
/// offered. This runs a process: callers keep it off their main loop.
pub fn offered_languages() -> std::io::Result<Languages> {
    let (shipped, linguas) = match shipped_languages() {
        Ok(shipped) => (shipped, None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), None),
        Err(error) => (Vec::new(), Some(error)),
    };
    let output = std::process::Command::new("/usr/bin/locale")
        .arg("-a")
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other("locale -a failed"));
    }
    Ok(Languages {
        offered: offered_from(&String::from_utf8_lossy(&output.stdout), &shipped),
        linguas,
    })
}

fn time_text(seconds: i64, format: &str, local: bool) -> Option<String> {
    let format = CString::new(format).ok()?;
    let time = libc::time_t::try_from(seconds).ok()?;
    let mut text = vec![0u8; TIME_TEXT_MAX];
    // SAFETY: `tm` is a plain C struct for which all zeroes is a valid value, and localtime_r and
    // gmtime_r only write it, from `time`, which outlives the call; a null result means they
    // wrote nothing usable, and nothing reads `tm` then. strftime writes at most `text.len()`
    // bytes into `text`, which it has to itself, reads `format`, NUL-terminated, and `tm`, and
    // returns the bytes written without the NUL, or 0 when they did not fit. Neither touches a
    // locale or a time zone that another thread changes: the time locale is the calling thread's,
    // and the time zone is read once, by the first localtime_r. One block for the three calls,
    // which share `tm`.
    #[allow(unsafe_code, clippy::multiple_unsafe_ops_per_block)]
    let written = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let broken = if local {
            libc::localtime_r(&time, &mut tm)
        } else {
            libc::gmtime_r(&time, &mut tm)
        };
        if broken.is_null() {
            return None;
        }
        libc::strftime(text.as_mut_ptr().cast(), text.len(), format.as_ptr(), &tm)
    };
    if written == 0 {
        return None;
    }
    text.truncate(written);
    String::from_utf8(text).ok()
}

/// An answer of `nl_langinfo`, read as a string or as a number, as glibc's own union.
#[repr(C)]
union LangInfo {
    string: *const libc::c_char,
    word: libc::c_uint,
}

/// The first day of the week, 0 for Sunday, from glibc's week `origin` and the `day` that
/// counts from it, 1 for the origin itself, as GTK's calendar computes it.
fn week_start(origin: u32, day: u8) -> std::io::Result<u8> {
    let invalid = |what: String| std::io::Error::new(std::io::ErrorKind::InvalidData, what);
    let origin_day = match origin {
        ORIGIN_SUNDAY => 0,
        ORIGIN_MONDAY => 1,
        other => return Err(invalid(format!("unknown week origin {other}"))),
    };
    match day {
        1..=7 => Ok((origin_day + day - 1) % 7),
        other => Err(invalid(format!(
            "glibc answered {other}, not a day from 1 to 7"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first weekday of an installed locale; a locale the system lacks skips its test with a
    /// line saying so (the rig's build image installs glibc-langpack-en and -it). The line goes
    /// to standard error directly, which the test harness does not capture, so a skip is seen.
    fn installed(name: &CStr) -> Option<u8> {
        match first_weekday_of(name) {
            Ok(day) => Some(day),
            Err(error) => {
                use std::io::Write as _;
                let line = format!("skipped: the locale {name:?} is not installed ({error})\n");
                assert!(std::io::stderr().write_all(line.as_bytes()).is_ok());
                None
            }
        }
    }

    #[test]
    fn italian_weeks_start_on_monday() {
        if let Some(day) = installed(c"it_IT.UTF-8") {
            assert_eq!(day, 1);
        }
    }

    #[test]
    fn american_weeks_start_on_sunday() {
        if let Some(day) = installed(c"en_US.UTF-8") {
            assert_eq!(day, 0);
        }
    }

    #[test]
    fn the_first_weekday_counts_from_the_weeks_origin() {
        // `week 7;19971130` with `first_weekday 2`, as it_IT: Monday.
        assert_eq!(week_start(ORIGIN_SUNDAY, 2).ok(), Some(1));
        // `week 7;19971201` with `first_weekday 1`: Monday too, which a Sunday origin read
        // for every locale would make Sunday.
        assert_eq!(week_start(ORIGIN_MONDAY, 1).ok(), Some(1));
        assert_eq!(week_start(ORIGIN_MONDAY, 7).ok(), Some(0));
        assert!(week_start(19_971_202, 1).is_err());
        assert!(week_start(ORIGIN_SUNDAY, 8).is_err());
    }

    #[test]
    fn the_c_locale_starts_on_sunday() {
        assert_eq!(first_weekday_of(c"C").ok(), Some(DEFAULT_FIRST_WEEKDAY));
    }

    #[test]
    fn the_decimal_point_is_the_numeric_locales() {
        assert_eq!(decimal_point_of(c"C").ok(), Some('.'));
        assert!(decimal_point_of(c"xx_NOWHERE.UTF-8").is_err());
        if installed(c"it_IT.UTF-8").is_some() {
            assert_eq!(decimal_point_of(c"it_IT.UTF-8").ok(), Some(','));
        }
    }

    #[test]
    fn a_missing_locale_is_an_error_not_sunday() {
        assert!(first_weekday_of(c"xx_NOWHERE.UTF-8").is_err());
    }

    #[test]
    fn a_time_is_formatted_with_the_names_of_the_threads_time_locale() {
        // Monday 2 November 2026, 09:05:00 UTC.
        let morning = 1_793_610_300;
        assert_eq!(utc_time_text(morning, "%H:%M").as_deref(), Some("09:05"));
        assert_eq!(
            utc_time_text(morning, "%A %-d %B").as_deref(),
            Some("Monday 2 November")
        );
        assert_eq!(utc_time_text(morning, ""), None, "an empty text is none");
        assert_eq!(utc_time_text(morning, "a\0b"), None, "a NUL is refused");
        if installed(c"it_IT.UTF-8").is_none() {
            return;
        }
        // On a thread of its own: the locale stays with it.
        let italian = std::thread::spawn(move || {
            use_time_locale_of(c"it_IT.UTF-8")
                .ok()
                .and_then(|()| utc_time_text(morning, "%A %-d %B"))
        })
        .join();
        assert_eq!(italian.ok().flatten().as_deref(), Some("lunedì 2 novembre"));
    }

    #[test]
    fn a_thread_takes_a_time_locale_it_can_load() {
        // On a thread of its own: the locale stays with it.
        let outcome = std::thread::spawn(|| {
            (
                use_time_locale_of(c"xx_NOWHERE.UTF-8").is_err(),
                use_time_locale_of(c"C").is_ok(),
            )
        })
        .join();
        assert_eq!(outcome.ok(), Some((true, true)));
    }

    fn env_from<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    fn mo_bytes(language: &str, entries: &[(&str, &str)]) -> Vec<u8> {
        let header_val = format!("Content-Type: text/plain; charset=UTF-8\nLanguage: {language}\n");
        let mut pairs: Vec<(&str, &str)> = vec![("", &header_val)];
        pairs.extend_from_slice(entries);
        let count = pairs.len() as u32;
        let orig_table = 28u32;
        let trans_table = orig_table + count * 8;
        let mut data_offset = trans_table + count * 8;

        let mut orig_meta = Vec::new();
        let mut trans_meta = Vec::new();
        let mut data = Vec::new();

        for (orig, trans) in &pairs {
            let o_bytes = orig.as_bytes();
            orig_meta.extend_from_slice(&(o_bytes.len() as u32).to_le_bytes());
            orig_meta.extend_from_slice(&data_offset.to_le_bytes());
            data.extend_from_slice(o_bytes);
            data.push(0);
            data_offset += o_bytes.len() as u32 + 1;

            let t_bytes = trans.as_bytes();
            trans_meta.extend_from_slice(&(t_bytes.len() as u32).to_le_bytes());
            trans_meta.extend_from_slice(&data_offset.to_le_bytes());
            data.extend_from_slice(t_bytes);
            data.push(0);
            data_offset += t_bytes.len() as u32 + 1;
        }

        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&orig_table.to_le_bytes());
        out.extend_from_slice(&trans_table.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&orig_meta);
        out.extend_from_slice(&trans_meta);
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn language_priority_list_is_expanded_and_deduplicated() {
        let env = env_from(&[
            ("LANG", "en_US.UTF-8"),
            ("LANGUAGE", "it_IT.UTF-8:it:de_DE"),
        ]);
        assert_eq!(languages(env, None), vec!["it_IT", "it", "de_DE", "de"]);
    }

    #[test]
    fn language_is_ignored_when_effective_locale_is_c_posix_or_unset() {
        assert!(languages(env_from(&[("LANGUAGE", "it:de")]), None).is_empty());
        assert!(languages(env_from(&[("LC_ALL", "C"), ("LANGUAGE", "it:de")]), None).is_empty());
        assert!(languages(
            env_from(&[("LC_MESSAGES", "POSIX"), ("LANGUAGE", "it:de")]),
            Some("LANG=it_IT.UTF-8\n")
        )
        .is_empty());
    }

    #[test]
    fn a_language_that_is_not_a_locale_name_is_skipped() {
        for bad in [
            "/var/tmp/x",
            "../x",
            "it/../../x",
            "it_IT/x",
            "it_",
            "_IT",
            "i",
            "it_I",
        ] {
            let pairs = [("LANG", "en_US.UTF-8"), ("LANGUAGE", bad)];
            // Skipped: at most LANG's own names are left (`../x` has no name before its dot).
            let found = languages(env_from(&pairs), None);
            assert!(
                found.is_empty() || found == ["en_US", "en"],
                "LANGUAGE={bad}: {found:?}"
            );
            let pairs = [("LC_ALL", bad)];
            let env = env_from(&pairs);
            assert!(languages(&env, None).is_empty(), "LC_ALL={bad}");
            assert!(time_languages(&env, None).is_empty(), "LC_ALL={bad}");
        }
        let env = env_from(&[("LANG", "it_IT.UTF-8"), ("LANGUAGE", "/var/tmp/x:de")]);
        assert_eq!(languages(env, None), vec!["de"]);
    }

    #[test]
    fn a_locale_name_still_names_its_catalogs() {
        for (locale, expected) in [
            ("it", vec!["it"]),
            ("it_IT.UTF-8", vec!["it_IT", "it"]),
            ("pt_BR", vec!["pt_BR", "pt"]),
            ("sr@latin", vec!["sr"]),
            ("es_419.UTF-8", vec!["es_419", "es"]),
            ("ckb_IQ", vec!["ckb_IQ", "ckb"]),
        ] {
            assert_eq!(
                languages(env_from(&[("LANG", locale)]), None),
                expected,
                "{locale}"
            );
        }
    }

    #[test]
    fn a_catalog_outside_the_locale_directory_is_never_read() {
        let root = std::env::temp_dir().join(format!("athanor-i18n-escape-{}", std::process::id()));
        let outside = root.join("outside/LC_MESSAGES");
        std::fs::create_dir_all(&outside).expect("fixture");
        std::fs::create_dir_all(root.join("locale")).expect("fixture");
        std::fs::write(
            outside.join("demo.mo"),
            mo_bytes("he", &[("Hello", "Shalom")]),
        )
        .expect("fixture");
        let language = root.join("outside").to_string_lossy().into_owned();
        let pairs = [("LANG", "it_IT.UTF-8"), ("LANGUAGE", language.as_str())];
        let catalog = Catalog::find_for_category(
            &root.join("locale"),
            "demo",
            env_from(&pairs),
            None,
            Category::Messages,
        )
        .expect("no catalog is an empty one");
        assert_eq!(catalog.tr("Hello"), "Hello");
        assert!(!catalog.is_rtl());
        std::fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn language_stops_at_c_or_posix() {
        let env = env_from(&[("LANG", "en_US.UTF-8"), ("LANGUAGE", "it:C:de")]);
        assert_eq!(languages(env, None), vec!["it"]);

        let env = env_from(&[("LANG", "en_US.UTF-8"), ("LANGUAGE", "POSIX:it")]);
        assert!(languages(env, None).is_empty());
    }

    #[test]
    fn time_languages_ignores_language_and_handles_c_and_posix() {
        let env = env_from(&[
            ("LANGUAGE", "fr"),
            ("LC_TIME", "it_IT.UTF-8"),
            ("LANG", "en_US.UTF-8"),
        ]);
        assert_eq!(time_languages(env, None), vec!["it_IT", "it"]);

        let c_env = env_from(&[("LC_TIME", "C"), ("LANG", "it_IT.UTF-8")]);
        assert!(time_languages(c_env, None).is_empty());

        let posix_env = env_from(&[("LC_ALL", "POSIX"), ("LANG", "it_IT.UTF-8")]);
        assert!(time_languages(posix_env, None).is_empty());
    }

    #[test]
    fn for_category_time_uses_lc_time_and_falls_back_to_messages() {
        let dir = tempfile_dir("time-category");
        let it_dir = dir.join("it/LC_MESSAGES");
        let en_dir = dir.join("en/LC_MESSAGES");
        assert!(std::fs::create_dir_all(&it_dir).is_ok());
        assert!(std::fs::create_dir_all(&en_dir).is_ok());
        assert!(std::fs::write(
            it_dir.join("test-domain.mo"),
            mo_bytes("it", &[("date", "italiano")]),
        )
        .is_ok());
        assert!(std::fs::write(
            en_dir.join("test-domain.mo"),
            mo_bytes("en", &[("date", "english")]),
        )
        .is_ok());

        // LC_TIME=en_US finds en catalog even when LANG=it_IT.
        let cat = Catalog::find_for_category(
            &dir,
            "test-domain",
            env_from(&[("LANG", "it_IT.UTF-8"), ("LC_TIME", "en_US.UTF-8")]),
            None,
            Category::Time,
        )
        .expect("load en time catalog");
        assert_eq!(cat.tr("date"), "english");

        // LC_TIME=de_DE (no de catalog) falls back to messages catalog (it).
        let cat = Catalog::find_for_category(
            &dir,
            "test-domain",
            env_from(&[("LANG", "it_IT.UTF-8"), ("LC_TIME", "de_DE.UTF-8")]),
            None,
            Category::Time,
        )
        .expect("fall back to it messages catalog");
        assert_eq!(cat.tr("date"), "italiano");

        // LC_TIME=C stays untranslated.
        let cat = Catalog::find_for_category(
            &dir,
            "test-domain",
            env_from(&[("LANG", "it_IT.UTF-8"), ("LC_TIME", "C")]),
            None,
            Category::Time,
        )
        .expect("C time catalog");
        assert_eq!(cat.tr("date"), "date");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tempfile_dir(name: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!("athanor-i18n-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn plural_rules_match_table() {
        assert_eq!(PluralRule::One.index(0), 0);
        assert_eq!(PluralRule::One.index(5), 0);
        assert_eq!(PluralRule::NotOne.index(0), 1);
        assert_eq!(PluralRule::NotOne.index(1), 0);
        assert_eq!(PluralRule::NotOne.index(2), 1);
        assert_eq!(PluralRule::MoreThanOne.index(0), 0);
        assert_eq!(PluralRule::MoreThanOne.index(1), 0);
        assert_eq!(PluralRule::MoreThanOne.index(2), 1);
        assert_eq!(PluralRule::Arabic.index(0), 0);
        assert_eq!(PluralRule::Arabic.index(1), 1);
        assert_eq!(PluralRule::Arabic.index(2), 2);
        assert_eq!(PluralRule::Arabic.index(5), 3);
        assert_eq!(PluralRule::Arabic.index(11), 4);
        assert_eq!(PluralRule::Arabic.index(101), 5);
    }

    #[test]
    fn rtl_detection_covers_shipped_and_wider_table() {
        for lang in ["ar", "ckb", "fa", "he", "ps", "sd", "ug", "ur", "yi"] {
            let cat = Catalog::parse(&mo_bytes(lang, &[])).expect("parse rtl mo");
            assert!(cat.is_rtl(), "{lang} should be RTL");
        }
        for lang in ["en", "it", "de"] {
            let cat = Catalog::parse(&mo_bytes(lang, &[])).expect("parse ltr mo");
            assert!(!cat.is_rtl(), "{lang} should be LTR");
        }
    }
}
