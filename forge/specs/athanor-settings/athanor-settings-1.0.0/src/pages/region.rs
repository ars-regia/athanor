//! Language and Region (doc_settings.md SE19, doc_languages.md LN4 to LN7): the user's language
//! through AccountsService `SetLanguages`, which asks no password for one's own account (spike
//! S8); the system language through localed `SetLocale`, as an administrator; and the region's
//! formats, `org.gnome.system.locale region`, through the table of SE7. All three apply at the
//! next login, so the page says so and offers "Log Out" (`os.athanor.Osd1.AskLogOut`).
//!
//! Maintainer decision, 2026-12-19: the user's language row sets the first language and keeps
//! the languages already stored after it, with full reordering in #2126; the page makes no call
//! of its own to end the session.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use athanor_bus_api::osd1;
use athanor_i18n::{offered_languages, Catalog, Offered};
use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_settings_core::writes::handle;
use glib::variant::ToVariant;

use super::sysbus::{self, ACCOUNTS, ACCOUNTS_PATH, LOCALED, LOCALED_PATH};
use super::{not_saved, Bind, Bound, Ctx, Notifier, Page, Reply, RowSpec};
use crate::gsettings::Store;
use crate::i18n::{msgid, tr, DOMAIN};
use crate::row;

const PAGE: &str = "region";
const LOCALE_SCHEMA: &str = "org.gnome.system.locale";
/// The suffixes after `@` of glibc's locale names that are words to translate: a script, a
/// variant of a language, the currency.
const MODIFIERS: [&str; 5] = [
    msgid("latin"),
    msgid("cyrillic"),
    msgid("devanagari"),
    msgid("valencia"),
    msgid("euro"),
];
/// What a control of the page does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Control {
    UserLanguage,
    SystemLanguage,
    Format,
    LogOut,
}

impl Bind for Control {
    type Slot = Control;

    fn slot(self) -> Option<Control> {
        Some(self)
    }
}

/// What the services told the page, and what it changed since the window opened.
#[derive(Default)]
struct State {
    /// AccountsService's `Languages` of the user, once read.
    languages: Option<Vec<String>>,
    /// localed's `LANG`, once read.
    system: Option<String>,
    /// The languages `locale -a` lists, read off the main loop once.
    offered: Option<Result<Vec<Offered>, String>>,
    /// What people call each locale, by its [`normalised`] name.
    names: HashMap<String, String>,
    /// The names could not be read: the next visit of the page tries again.
    unnamed: bool,
    /// Why a read failed.
    unread: Option<String>,
    /// A language or a format changed: it applies at the next login.
    changed: bool,
    /// The answers to writes, in order, for the page to show on their rows at the next draw.
    answers: Vec<Reply<Control>>,
}

/// The page of SE19 for language and region.
pub struct Region {
    system_bus: Option<gio::DBusConnection>,
    session_bus: Option<gio::DBusConnection>,
    store: Store,
    /// [`read_language_names`]; a test lends another.
    namer: fn() -> Result<HashMap<String, String>, String>,
    /// `locale -a` was started: the image's locales do not change while Settings runs.
    listing: bool,
    state: Rc<RefCell<State>>,
    started: bool,
    bound: Bound<Control>,
    /// The locales each drop-down was drawn with, in order.
    choices: Vec<(Control, Vec<String>)>,
    /// The failures, of the listing and of the reads, as drawn last: a new one is spoken.
    failed: [Option<String>; 2],
    /// Those to speak.
    unsaid: Vec<String>,
}

/// The language and country of each locale as people call them, keyed by [`normalised`] name,
/// from `listing`, what `locale -av` prints, and `all`, what `locale -a` prints, each word as
/// `translate` gives it from an iso-codes catalog.
fn language_names(
    listing: &str,
    all: &str,
    translate: impl Fn(&str, &str) -> String,
) -> HashMap<String, String> {
    let mut entries: Vec<(&str, &str, &str)> = Vec::new();
    for line in listing.lines() {
        if let Some(rest) = line.strip_prefix("locale: ") {
            entries.push((rest.split_whitespace().next().unwrap_or_default(), "", ""));
        } else if let (Some((key, value)), Some(entry)) = (line.split_once('|'), entries.last_mut())
        {
            match key.trim() {
                "language" => entry.1 = value.trim(),
                "territory" => entry.2 = value.trim(),
                _ => {}
            }
        }
    }
    entries
        .into_iter()
        .filter(|(_, language, _)| !language.is_empty())
        .filter_map(|(printed, language, territory)| {
            // `locale -av` cuts a name at 15 characters: the whole one is the only name that
            // starts so, and with two of them the entry names neither.
            let locale = if printed.len() < 15 {
                printed
            } else {
                let mut whole = all.lines().filter(|name| name.starts_with(printed));
                match (whole.next(), whole.next()) {
                    (Some(name), None) => name,
                    _ => return None,
                }
            };
            let mut name = translate("iso_639-3", language);
            // glibc says "Swiss High German" or "British English"; iso-codes knows the last word.
            if name == language {
                if let Some(last) = language.rsplit(' ').next() {
                    let word = translate("iso_639-3", last);
                    if word != last {
                        name = word;
                    }
                }
            }
            let first = name.split(';').next().unwrap_or_default();
            let mut chars = first.chars();
            let mut name: String = chars
                .next()
                .into_iter()
                .flat_map(char::to_uppercase)
                .chain(chars)
                .collect();
            let mut inside = Vec::new();
            if !territory.is_empty() {
                inside.push(translate("iso_3166-1", territory));
            }
            if let Some((_, modifier)) = locale.split_once('@') {
                inside.push(if MODIFIERS.contains(&modifier) {
                    translate(DOMAIN, modifier)
                } else {
                    modifier.to_owned()
                });
            }
            if !inside.is_empty() {
                name = format!("{name} ({})", inside.join(", "));
            }
            Some((normalised(locale), name))
        })
        .collect()
}

/// [`language_names`] of the image's locales, in the interface's language.
fn read_language_names() -> Result<HashMap<String, String>, String> {
    let locale = |argument: &str| {
        let listed = std::process::Command::new("/usr/bin/locale")
            .arg(argument)
            .output()
            .map_err(|error| error.to_string())?;
        if !listed.status.success() {
            return Err(format!("locale {argument}: {}", listed.status));
        }
        Ok(String::from_utf8_lossy(&listed.stdout).into_owned())
    };
    let (listing, all) = (locale("-av")?, locale("-a")?);
    let catalogs = ["iso_639-3", "iso_3166-1", DOMAIN].map(|domain| {
        let catalog = Catalog::load(domain).unwrap_or_else(|(path, error)| {
            tracing::warn!(%error, path = %path.display(), "names stay in English");
            Catalog::empty()
        });
        (domain, catalog)
    });
    Ok(language_names(&listing, &all, |domain, word| {
        catalogs
            .iter()
            .find(|(each, _)| *each == domain)
            .map_or(word, |(_, catalog)| catalog.tr(word))
            .to_owned()
    }))
}

/// The page, on the system and session buses and the default GSettings.
pub fn new() -> Box<dyn Page> {
    Box::new(Region::new(None, None, Store::default(), None))
}

/// The user's object of AccountsService, found by the user's id, handed to `then` with the bus.
fn with_user(
    lent: &Option<gio::DBusConnection>,
    then: impl FnOnce(Result<(gio::DBusConnection, String), String>) + 'static,
) {
    sysbus::system(lent, move |bus| {
        let bus = match bus {
            Ok(bus) => bus,
            Err(error) => return then(Err(error)),
        };
        let Some(uid) = sysbus::own_uid() else {
            return then(Err(tr("the user's id cannot be read")));
        };
        let found_on = bus.clone();
        sysbus::call(
            &bus,
            ACCOUNTS,
            ACCOUNTS_PATH,
            ACCOUNTS,
            "FindUserById",
            Some((i64::from(uid),).to_variant()),
            false,
            move |found| {
                then(found.and_then(|reply| {
                    reply
                        .child_value(0)
                        .str()
                        .map(|path| (found_on, path.to_owned()))
                        .ok_or_else(|| tr("AccountsService named no user"))
                }));
            },
        );
    });
}

impl Region {
    /// The page, with `system_bus` and `session_bus` in place of the real ones, `store` for
    /// GSettings and `offered` for what `locale -a` lists; a test lends them.
    pub fn new(
        system_bus: Option<gio::DBusConnection>,
        session_bus: Option<gio::DBusConnection>,
        store: Store,
        offered: Option<Vec<Offered>>,
    ) -> Self {
        let state = State {
            offered: offered.map(Ok),
            ..State::default()
        };
        Self {
            system_bus,
            session_bus,
            store,
            namer: read_language_names,
            listing: false,
            state: Rc::new(RefCell::new(state)),
            started: false,
            bound: Bound::default(),
            choices: Vec::new(),
            failed: [None, None],
            unsaid: Vec::new(),
        }
    }

    /// Reads the user's languages and localed's `LANG`; each answer draws the page again.
    fn read(&self, dirty: &Notifier) {
        let (state, notify) = (self.state.clone(), dirty.clone());
        with_user(&self.system_bus, move |found| match found {
            Ok((bus, path)) => sysbus::property(
                &bus,
                ACCOUNTS,
                &path,
                "org.freedesktop.Accounts.User",
                "Languages",
                move |languages| {
                    let mut state = state.borrow_mut();
                    match languages {
                        Ok(list) => {
                            state.languages = Some(strings(&list, "Languages").unwrap_or_else(|error| {
                                tracing::error!(%error, "the user's languages are not readable");
                                Vec::new()
                            }));
                        }
                        Err(error) => state.unread = Some(error),
                    }
                    notify.notify();
                },
            ),
            Err(error) => {
                state.borrow_mut().unread = Some(error);
                notify.notify();
            }
        });
        let (state, notify) = (self.state.clone(), dirty.clone());
        sysbus::system(&self.system_bus, move |bus| match bus {
            Ok(bus) => sysbus::property(
                &bus,
                LOCALED,
                LOCALED_PATH,
                LOCALED,
                "Locale",
                move |locale| {
                    let mut state = state.borrow_mut();
                    match locale {
                        Ok(list) => {
                            state.system = strings(&list, "Locale")
                                .unwrap_or_else(|error| {
                                    tracing::error!(%error, "localed's locale is not readable");
                                    Vec::new()
                                })
                                .iter()
                                .find_map(|entry| entry.strip_prefix("LANG=").map(str::to_owned))
                                .or_else(|| Some(String::new()));
                        }
                        Err(error) => state.unread = Some(error),
                    }
                    notify.notify();
                },
            ),
            Err(error) => {
                state.borrow_mut().unread = Some(error);
                notify.notify();
            }
        });
    }

    /// A drop-down row over the offered languages, each labelled with its mark, with `current`
    /// chosen; a current language the list lacks is put first.
    #[allow(clippy::too_many_arguments)]
    fn language_row(
        &mut self,
        ctx: &Ctx,
        ui: &mut Ui,
        parent: WidgetId,
        control: Control,
        title: &str,
        note: String,
        current: &str,
    ) {
        let state = self.state.borrow();
        let mut locales: Vec<(String, String)> = match &state.offered {
            Some(Ok(offered)) => sorted(offered, &state.names)
                .map(|each| (each.locale.clone(), mark(each.complete)))
                .collect(),
            _ => Vec::new(),
        };
        if !current.is_empty()
            && !locales
                .iter()
                .any(|(locale, _)| same_locale(locale, current))
        {
            locales.insert(0, (current.to_owned(), mark(false)));
        }
        let labels: Vec<String> = locales
            .iter()
            .map(|(locale, mark)| format!("{} — {mark}", called(&state.names, locale)))
            .collect();
        drop(state);
        let items: Vec<&str> = labels.iter().map(String::as_str).collect();
        let selected = locales
            .iter()
            .position(|(locale, _)| same_locale(locale, current))
            .unwrap_or_default();
        let spec = RowSpec {
            control,
            title,
            note,
        };
        self.bound
            .drop_down(ui, parent, ctx.look, spec, &items, selected);
        self.choices.push((
            control,
            locales.into_iter().map(|(locale, _)| locale).collect(),
        ));
    }

    fn group(ctx: &Ctx, ui: &mut Ui, parent: WidgetId, name: &str) -> WidgetId {
        let group = ui.add(parent, Kind::Group(name.to_owned()));
        row::heading(ui, group, ctx.look, name);
        group
    }

    /// The locale the drop-down of `control` shows at `at`.
    fn choice(&self, control: Control, at: usize) -> Option<String> {
        self.choices
            .iter()
            .find(|(each, _)| *each == control)
            .and_then(|(_, locales)| locales.get(at).cloned())
    }

    /// Records the service's answer to a write of `control` and asks for a draw.
    fn answered(
        state: &RefCell<State>,
        dirty: &Notifier,
        control: Control,
        reply: Result<(), String>,
        done: impl FnOnce(&mut State),
    ) {
        let mut state = state.borrow_mut();
        match &reply {
            Ok(()) => {
                state.changed = true;
                done(&mut state);
            }
            Err(error) => tracing::error!(%error, ?control, "a language setting was refused"),
        }
        state.answers.push((control, reply));
        dirty.notify();
    }

    /// The user's language: `choice` first, the languages already stored after it.
    fn set_user_language(&self, ctx: &Ctx, choice: String) {
        let kept = self.state.borrow().languages.clone().unwrap_or_default();
        let mut list = vec![choice.clone()];
        list.extend(kept.into_iter().filter(|each| !same_locale(each, &choice)));
        let (state, dirty) = (self.state.clone(), ctx.dirty.clone());
        with_user(&self.system_bus, move |found| match found {
            Ok((bus, path)) => {
                let sent = list.clone();
                sysbus::call(
                    &bus,
                    ACCOUNTS,
                    &path,
                    "org.freedesktop.Accounts.User",
                    "SetLanguages",
                    Some((sent,).to_variant()),
                    false,
                    move |reply| {
                        Self::answered(
                            &state,
                            &dirty,
                            Control::UserLanguage,
                            reply.map(|_| ()),
                            |state| state.languages = Some(list),
                        );
                    },
                );
            }
            Err(error) => Self::answered(&state, &dirty, Control::UserLanguage, Err(error), |_| {}),
        });
    }

    /// The system language, as an administrator: `SetLocale` with `LANG` changed and every other
    /// entry localed holds now, read just before the call. `SetLocale` replaces the whole set, and
    /// `LC_*` or `LANGUAGE` may have changed since the page read them.
    fn set_system_language(&self, ctx: &Ctx, choice: String) {
        let (state, dirty) = (self.state.clone(), ctx.dirty.clone());
        sysbus::system(&self.system_bus, move |bus| match bus {
            Ok(bus) => {
                let sender = bus.clone();
                sysbus::property(
                    &bus,
                    LOCALED,
                    LOCALED_PATH,
                    LOCALED,
                    "Locale",
                    move |held| {
                        // A value that does not decode is no empty set: SetLocale would wipe it.
                        let held = match held.and_then(|held| strings(&held, "Locale")) {
                            Ok(held) => held,
                            Err(error) => {
                                Self::answered(
                                    &state,
                                    &dirty,
                                    Control::SystemLanguage,
                                    Err(error),
                                    |_| {},
                                );
                                return;
                            }
                        };
                        let mut entries: Vec<String> = held
                            .into_iter()
                            .filter(|entry| !entry.starts_with("LANG="))
                            .collect();
                        entries.insert(0, format!("LANG={choice}"));
                        let language = choice.clone();
                        sysbus::call(
                            &sender,
                            LOCALED,
                            LOCALED_PATH,
                            LOCALED,
                            "SetLocale",
                            Some((entries, true).to_variant()),
                            true,
                            move |reply| {
                                Self::answered(
                                    &state,
                                    &dirty,
                                    Control::SystemLanguage,
                                    reply.map(|_| ()),
                                    |state| state.system = Some(language),
                                );
                            },
                        );
                    },
                );
            }
            Err(error) => {
                Self::answered(&state, &dirty, Control::SystemLanguage, Err(error), |_| {})
            }
        });
    }

    /// The region: the key of the table, alone.
    fn set_region(&self, ctx: &Ctx, choice: &str) {
        let result = handle::<String>(PAGE, LOCALE_SCHEMA, "region")
            .ok_or_else(|| "region is not in the table".to_owned())
            .and_then(|region| {
                self.store
                    .write(&region, choice.to_owned())
                    .map_err(|error| error.to_string())
            });
        Self::answered(&self.state, ctx.dirty, Control::Format, result, |_| {});
    }

    /// Lists the locales on a worker thread, and draws the page again with the answer: `locale
    /// -a` is a process, and the main loop is Sal's.
    fn list_languages(&self, dirty: &Notifier) {
        let (state, notify, namer) = (self.state.clone(), dirty.clone(), self.namer);
        glib::spawn_future_local(async move {
            let names = gio::spawn_blocking(namer)
                .await
                .map_err(|_| "the listing stopped".to_owned())
                .and_then(|names| names);
            {
                let mut state = state.borrow_mut();
                state.unnamed = names.is_err();
                match names {
                    Ok(names) => state.names = names,
                    Err(error) => tracing::error!(%error, "languages are shown by their codes"),
                }
            }
            let listed = gio::spawn_blocking(offered_languages)
                .await
                .map_err(|_| "the listing stopped".to_owned())
                .and_then(|listed| listed.map_err(|error| error.to_string()))
                .map(|languages| {
                    if let Some(error) = &languages.linguas {
                        tracing::error!(%error, "LINGUAS is unreadable: every language is partial");
                    }
                    languages.offered
                });
            state.borrow_mut().offered = Some(listed);
            notify.notify();
        });
    }

    /// Asks the session's dialog to end the session: the page makes no call of its own to do so.
    fn log_out(&self, ctx: &Ctx) {
        let (state, dirty) = (self.state.clone(), ctx.dirty.clone());
        sysbus::session(&self.session_bus, move |bus| match bus {
            Ok(bus) => sysbus::call(
                &bus,
                osd1::NAME,
                osd1::PATH,
                osd1::INTERFACE,
                "AskLogOut",
                None,
                false,
                move |reply| {
                    // The dialog is the only way out the page offers: a refusal is shown on its
                    // row, and the page does not mark the language as changed again.
                    if let Err(error) = reply {
                        tracing::error!(%error, "the log-out dialog is not shown");
                        let answer = (Control::LogOut, Err(error));
                        state.borrow_mut().answers.push(answer);
                        dirty.notify();
                    }
                },
            ),
            Err(error) => {
                tracing::error!(%error, "the session bus is not reachable");
                let answer = (Control::LogOut, Err(error));
                state.borrow_mut().answers.push(answer);
                dirty.notify();
            }
        });
    }
}

/// What `locale` is called, or its own name when the image does not list it.
fn called(names: &HashMap<String, String>, locale: &str) -> String {
    names
        .get(&normalised(locale))
        .map_or_else(|| locale.to_owned(), Clone::clone)
}

/// `offered`, the complete languages first (LN4), then by name.
fn sorted<'a>(
    offered: &'a [Offered],
    names: &HashMap<String, String>,
) -> impl Iterator<Item = &'a Offered> {
    let mut sorted: Vec<&Offered> = offered.iter().collect();
    sorted.sort_by_cached_key(|each| {
        let name = names.get(&normalised(&each.locale));
        (!each.complete, name.map(glib::CollationKey::from))
    });
    sorted.into_iter()
}

/// A property's list of strings, or why it is not one.
fn strings(value: &glib::Variant, name: &str) -> Result<Vec<String>, String> {
    value
        .get::<Vec<String>>()
        .ok_or_else(|| format!("{name} is not a list of strings"))
}

/// A locale as comparable text: the name in lower case and the codeset without its dashes, so
/// `en_US.UTF-8` and `en_US.utf8` are one.
fn normalised(locale: &str) -> String {
    match locale.split_once('.') {
        Some((name, codeset)) => {
            let (codeset, modifier) = codeset.split_once('@').unwrap_or((codeset, ""));
            let at = if modifier.is_empty() {
                String::new()
            } else {
                format!("@{modifier}")
            };
            format!(
                "{}.{}{at}",
                name.to_lowercase(),
                codeset.replace('-', "").to_lowercase()
            )
        }
        None => locale.to_lowercase(),
    }
}

/// Whether two names are the same locale, whatever the spelling of their codeset.
fn same_locale(a: &str, b: &str) -> bool {
    normalised(a) == normalised(b)
}

/// "Complete" or "Partial translation" (LN4).
fn mark(complete: bool) -> String {
    if complete {
        tr("Complete")
    } else {
        tr("Partial translation")
    }
}

impl Page for Region {
    fn leave(&mut self) {
        self.bound.left();
        self.started = false;
        self.failed = [None, None];
        let mut state = self.state.borrow_mut();
        state.unread = None;
        let again = state.unnamed || matches!(state.offered, Some(Err(_)));
        // One still in flight is left to answer.
        if again && state.offered.is_some() {
            state.offered = None;
            self.listing = false;
        }
    }

    fn keeps_refusal(&self) -> bool {
        true
    }

    fn refusal(&mut self) -> Option<String> {
        if !self.unsaid.is_empty() {
            return Some(std::mem::take(&mut self.unsaid).join(" "));
        }
        self.bound.refusal_as(|control, error| match control {
            Control::LogOut => tr("Cannot log out: {}").replacen("{}", error, 1),
            _ => not_saved(error),
        })
    }

    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.bound.clear_controls();
        self.choices.clear();
        if !self.started {
            self.started = true;
            self.read(ctx.dirty);
        }
        if !self.listing && self.state.borrow().offered.is_none() {
            self.listing = true;
            self.list_languages(ctx.dirty);
        }
        let (languages, system, unread, changed, offered) = {
            let mut state = self.state.borrow_mut();
            self.bound.answered(std::mem::take(&mut state.answers));
            (
                state.languages.clone(),
                state.system.clone(),
                state.unread.clone(),
                state.changed,
                state.offered.clone(),
            )
        };
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Language and Region"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let view = ui.scroll(column, ctx.look.view_height());
        let body = row::column(ui, view);

        let failed = [
            offered
                .as_ref()
                .and_then(|listed| listed.as_ref().err())
                .map(|error| {
                    tracing::error!(%error, "the languages are not listed");
                    tr("The languages cannot be listed: {}").replacen("{}", error, 1)
                }),
            unread.map(|error| {
                tr("The language settings cannot be read: {}").replacen("{}", &error, 1)
            }),
        ];
        for (text, last) in failed.iter().zip(&self.failed) {
            let Some(text) = text else { continue };
            if last.as_ref() != Some(text) {
                self.unsaid.push(text.clone());
            }
            let label = ui.add(body, Kind::Label(text.clone()));
            ctx.look.note(ui, label);
        }
        self.failed = failed;

        if let Some(languages) = &languages {
            let group = Self::group(ctx, ui, body, &tr("Language"));
            let current = languages.first().map_or("", String::as_str).to_owned();
            let note = self
                .bound
                .note(Control::UserLanguage, tr("The language of your programs"));
            self.language_row(
                ctx,
                ui,
                group,
                Control::UserLanguage,
                &tr("Language"),
                note,
                &current,
            );
        }
        if let Some(system) = &system {
            let group = Self::group(ctx, ui, body, &tr("Login screen and new users"));
            let note = self.bound.note(
                Control::SystemLanguage,
                tr("Asks for an administrator's password"),
            );
            self.language_row(
                ctx,
                ui,
                group,
                Control::SystemLanguage,
                &tr("System language"),
                note,
                system,
            );
        }

        let region = handle::<String>(PAGE, LOCALE_SCHEMA, "region")
            .and_then(|region| self.store.read(&region).ok());
        if let Some(region) = region {
            let group = Self::group(ctx, ui, body, &tr("Formats"));
            let mut locales = vec![String::new()];
            let names = self.state.borrow().names.clone();
            if let Some(Ok(offered)) = &offered {
                locales.extend(sorted(offered, &names).map(|each| each.locale.clone()));
            }
            if !locales.iter().any(|each| same_locale(each, &region)) {
                locales.push(region.clone());
            }
            let labels: Vec<String> = locales
                .iter()
                .map(|locale| {
                    if locale.is_empty() {
                        tr("Same as the language")
                    } else {
                        called(&names, locale)
                    }
                })
                .collect();
            let items: Vec<&str> = labels.iter().map(String::as_str).collect();
            let selected = locales
                .iter()
                .position(|locale| same_locale(locale, &region))
                .unwrap_or_default();
            let note = self
                .bound
                .note(Control::Format, tr("Dates, numbers, currency and units"));
            let spec = RowSpec {
                control: Control::Format,
                title: &tr("Formats"),
                note,
            };
            self.bound
                .drop_down(ui, group, ctx.look, spec, &items, selected);
            self.choices.push((Control::Format, locales));
        }

        if changed {
            let group = Self::group(ctx, ui, body, &tr("Next login"));
            let note = self
                .bound
                .error(Control::LogOut)
                .map(|error| tr("Cannot log out: {}").replacen("{}", error, 1));
            let id = row::button(
                ui,
                group,
                ctx.look,
                &tr("Applies at your next login"),
                note.as_deref(),
                &tr("Log Out"),
            );
            self.bound.push(id, Control::LogOut);
        }
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        let (Event::Changed(id) | Event::Clicked(id)) = *event else {
            return;
        };
        let Some(control) = self.bound.find(id) else {
            return;
        };
        let at = ui.chosen(id).unwrap_or_default();
        match control {
            Control::UserLanguage => {
                if let Some(choice) = self.choice(control, at) {
                    self.set_user_language(ctx, choice);
                }
            }
            Control::SystemLanguage => {
                if let Some(choice) = self.choice(control, at) {
                    self.set_system_language(ctx, choice);
                }
            }
            Control::Format => {
                if let Some(choice) = self.choice(control, at) {
                    self.set_region(ctx, &choice);
                }
            }
            Control::LogOut => self.log_out(ctx),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gsettings::testing;
    use crate::pages::sysbus::fake::{pump, start, Fake};
    use crate::pages::test_harness::Harness;

    const SCHEMA: &str = r#"<schemalist><schema id="org.gnome.system.locale" path="/org/gnome/system/locale/">
<key name="region" type="s"><default>''</default><summary>s</summary></key>
</schema></schemalist>"#;

    fn offered() -> Vec<Offered> {
        [
            ("en_US.utf8", true),
            ("it_IT.utf8", true),
            ("de_DE.utf8", false),
        ]
        .into_iter()
        .map(|(locale, complete)| Offered {
            locale: locale.to_owned(),
            complete,
        })
        .collect()
    }

    /// A page on the fake services and a private keyfile, drawn once the services answered.
    pub(crate) fn ready(name: &str) -> (Region, Fake, Harness, testing::Private) {
        let private = testing::private(
            name,
            &[("org.gnome.system.locale.gschema.xml", SCHEMA)],
            "/",
        );
        let fake = start(name);
        let (page, harness) = ready_on(&fake, &private);
        (page, fake, harness, private)
    }

    /// The same on a fake the caller holds: one thread can hold only one.
    pub(crate) fn ready_on(fake: &Fake, private: &testing::Private) -> (Region, Harness) {
        let mut page = Region::new(
            Some(fake.client.clone()),
            Some(fake.client.clone()),
            private.store(),
            Some(offered()),
        );
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let state = page.state.clone();
        pump(|| state.borrow().languages.is_some() && state.borrow().system.is_some());
        harness.draw(&mut page);
        (page, harness)
    }

    fn calls(fake: &Fake, method: &str) -> Vec<(String, bool)> {
        fake.calls
            .borrow()
            .iter()
            .filter(|(each, _, _)| each == method)
            .map(|(_, text, asks)| (text.clone(), *asks))
            .collect()
    }

    #[test]
    fn the_user_language_is_set_through_accountsservice_with_the_others_kept_after_it() {
        let (mut page, fake, mut harness, _private) = ready("region-user");
        harness.choose(&mut page, "Language", 1);
        pump(|| !calls(&fake, "SetLanguages").is_empty());
        assert_eq!(
            calls(&fake, "SetLanguages"),
            [("(['it_IT.utf8', 'en_US.utf8'],)".to_owned(), false)],
            "one call, a non-empty list, no prompt asked for"
        );
        assert_eq!(*fake.languages.borrow(), ["it_IT.utf8", "en_US.utf8"]);
        let state = page.state.clone();
        pump(|| state.borrow().changed);
        harness.draw(&mut page);
        assert!(
            page.bound.widget(Control::LogOut).is_some(),
            "Log Out is offered"
        );
    }

    #[test]
    fn a_refused_language_is_noted_on_its_row_and_the_stored_value_holds() {
        let (mut page, fake, mut harness, _private) = ready("region-refused");
        fake.deny.set(true);
        harness.choose(&mut page, "Language", 1);
        let state = page.state.clone();
        pump(|| !state.borrow().answers.is_empty());
        harness.draw(&mut page);
        assert!(page.bound.error(Control::UserLanguage).is_some());
        assert_eq!(*fake.languages.borrow(), ["en_US.utf8"]);
        assert!(page.bound.widget(Control::LogOut).is_none());
    }

    #[test]
    fn the_system_language_is_asked_of_an_administrator() {
        let (mut page, fake, mut harness, _private) = ready("region-system");
        harness.choose(&mut page, "System language", 2);
        pump(|| !calls(&fake, "SetLocale").is_empty());
        assert_eq!(
            calls(&fake, "SetLocale"),
            [("(['LANG=de_DE.utf8'], true)".to_owned(), true)]
        );
        assert_eq!(*fake.locale.borrow(), ["LANG=de_DE.utf8"]);
    }

    #[test]
    fn a_region_writes_its_key_alone_and_log_out_asks_the_dialog_only() {
        let (mut page, fake, mut harness, _private) = ready("region-format");
        harness.choose(&mut page, "Formats", 2);
        let key = handle::<String>(PAGE, LOCALE_SCHEMA, "region").expect("the key");
        assert_eq!(page.store.read(&key).as_deref(), Ok("it_IT.utf8"));
        harness.draw(&mut page);
        let id = page.bound.widget(Control::LogOut).expect("Log Out");
        harness.event(&mut page, &Event::Clicked(id));
        pump(|| !calls(&fake, "AskLogOut").is_empty());
        assert!(calls(&fake, "SetLanguages").is_empty() && calls(&fake, "SetLocale").is_empty());
    }

    #[test]
    fn the_system_language_resends_every_entry_it_read_with_only_lang_changed() {
        let private = testing::private(
            "region-entries",
            &[("org.gnome.system.locale.gschema.xml", SCHEMA)],
            "/",
        );
        let fake = start("region-entries");
        *fake.locale.borrow_mut() = ["LANG=en_US.utf8", "LC_TIME=it_IT.utf8", "LANGUAGE=en"]
            .map(str::to_owned)
            .to_vec();
        let mut page = Region::new(
            Some(fake.client.clone()),
            Some(fake.client.clone()),
            private.store(),
            Some(offered()),
        );
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let state = page.state.clone();
        pump(|| state.borrow().languages.is_some() && state.borrow().system.is_some());
        harness.draw(&mut page);
        harness.choose(&mut page, "System language", 2);
        pump(|| !calls(&fake, "SetLocale").is_empty());
        assert_eq!(
            *fake.locale.borrow(),
            ["LANG=de_DE.utf8", "LC_TIME=it_IT.utf8", "LANGUAGE=en"],
            "the other entries of the set are kept"
        );
    }

    #[test]
    fn a_stored_language_in_another_spelling_is_the_offered_one_and_is_not_kept_twice() {
        assert!(same_locale("en_US.UTF-8", "en_US.utf8"));
        assert!(same_locale("EN_us.utf-8", "en_US.utf8"));
        assert!(!same_locale("en_US.utf8", "en_GB.utf8"));
        assert!(!same_locale("sr_RS.utf8@latin", "sr_RS.utf8"));
        let (mut page, fake, mut harness, _private) = ready("region-spelling");
        *fake.languages.borrow_mut() = vec!["en_US.UTF-8".to_owned(), "it_IT.UTF-8".to_owned()];
        page.state.borrow_mut().languages = Some(fake.languages.borrow().clone());
        harness.draw(&mut page);
        let (_, locales) = page
            .choices
            .iter()
            .find(|(control, _)| *control == Control::UserLanguage)
            .expect("the language row");
        assert_eq!(
            locales
                .iter()
                .filter(|each| same_locale(each, "en_US.utf8"))
                .count(),
            1,
            "no duplicate entry for the stored spelling"
        );
        harness.choose(&mut page, "Language", 1);
        pump(|| !calls(&fake, "SetLanguages").is_empty());
        assert_eq!(
            *fake.languages.borrow(),
            ["it_IT.utf8", "en_US.UTF-8"],
            "the chosen language once, then the other stored one"
        );
    }

    #[test]
    fn a_refused_log_out_is_shown_on_its_row() {
        let (mut page, fake, mut harness, _private) = ready("region-logout");
        harness.choose(&mut page, "Language", 1);
        let state = page.state.clone();
        pump(|| state.borrow().changed);
        harness.draw(&mut page);
        // No osd answers: the fake refuses every call from here on.
        fake.deny.set(true);
        let id = page.bound.widget(Control::LogOut).expect("Log Out");
        harness.event(&mut page, &Event::Clicked(id));
        pump(|| !state.borrow().answers.is_empty());
        harness.draw(&mut page);
        assert!(page.bound.error(Control::LogOut).is_some());
        assert!(
            harness
                .labels()
                .iter()
                .any(|label| label.starts_with("Cannot log out: ")),
            "the row says it is the log-out that failed"
        );
    }

    #[test]
    fn the_system_language_keeps_what_localed_holds_when_it_is_set_not_when_it_was_read() {
        let (mut page, fake, mut harness, _private) = ready("region-fresh");
        *fake.locale.borrow_mut() = ["LANG=en_US.utf8", "LC_TIME=fr_FR.utf8"]
            .map(str::to_owned)
            .to_vec();
        harness.choose(&mut page, "System language", 2);
        pump(|| !calls(&fake, "SetLocale").is_empty());
        assert_eq!(
            *fake.locale.borrow(),
            ["LANG=de_DE.utf8", "LC_TIME=fr_FR.utf8"],
            "an entry changed after the page read is not overwritten"
        );
    }

    #[test]
    fn a_region_in_another_spelling_is_not_listed_twice() {
        let (mut page, _fake, mut harness, private) = ready("region-formats");
        let key = handle::<String>(PAGE, LOCALE_SCHEMA, "region").expect("the key");
        page.store
            .write(&key, "it_IT.UTF-8".to_owned())
            .expect("written");
        harness.draw(&mut page);
        let (_, locales) = page
            .choices
            .iter()
            .find(|(control, _)| *control == Control::Format)
            .expect("the formats row");
        assert_eq!(
            locales
                .iter()
                .filter(|each| same_locale(each, "it_IT.utf8"))
                .count(),
            1
        );
        drop(private);
    }

    #[test]
    fn a_locale_that_does_not_decode_is_refused_and_wipes_nothing() {
        let (mut page, fake, mut harness, _private) = ready("region-badlocale");
        fake.bad_locale.set(true);
        harness.choose(&mut page, "System language", 2);
        let state = page.state.clone();
        pump(|| !state.borrow().answers.is_empty());
        harness.draw(&mut page);
        assert!(
            calls(&fake, "SetLocale").is_empty(),
            "no SetLocale with an empty set"
        );
        assert!(page.bound.error(Control::SystemLanguage).is_some());
        assert!(harness
            .labels()
            .iter()
            .any(|label| label.contains("not a list of strings")));
    }

    /// M16f: an error read once goes when the page is left.
    #[test]
    fn leaving_the_page_forgets_its_errors() {
        let (mut page, fake, mut harness, _private) = ready("region-leave");
        fake.deny.set(true);
        harness.choose(&mut page, "Language", 1);
        let state = page.state.clone();
        pump(|| !state.borrow().answers.is_empty());
        harness.draw(&mut page);
        state.borrow_mut().unread = Some("a failure".to_owned());
        page.leave();
        fake.deny.set(false);
        harness.draw(&mut page);
        assert!(page.bound.error(Control::UserLanguage).is_none());
        assert!(!harness
            .labels()
            .iter()
            .any(|label| label.contains("cannot be read")));
    }

    /// The answer came while no window was open: nothing drew it before the page is left.
    #[test]
    fn leaving_the_page_keeps_a_refusal_not_yet_shown() {
        let (mut page, fake, mut harness, _private) = ready("region-leave-unsaid");
        fake.deny.set(true);
        harness.choose(&mut page, "Language", 1);
        let state = page.state.clone();
        pump(|| !state.borrow().answers.is_empty());
        page.leave();
        harness.draw(&mut page);
        assert!(page.bound.error(Control::UserLanguage).is_some());
        page.leave();
        harness.draw(&mut page);
        assert!(
            page.bound.error(Control::UserLanguage).is_none(),
            "said once"
        );
        assert!(page.keeps_refusal(), "the window leaves it to the page");
    }

    /// Several answers came before a draw: the last one of the row counts.
    #[test]
    fn the_last_answer_of_a_row_is_the_one_shown() {
        use Control::{Format, UserLanguage};
        let (mut page, _fake, mut harness, _private) = ready("region-last");
        for (answers, refused) in [
            (vec![(UserLanguage, true), (UserLanguage, false)], true),
            (vec![(UserLanguage, false), (UserLanguage, true)], false),
            (
                vec![(UserLanguage, false), (UserLanguage, true), (Format, true)],
                false,
            ),
            (vec![(UserLanguage, false), (Format, true)], true),
        ] {
            for &(control, taken) in &answers {
                let reply = if taken { Ok(()) } else { Err("no".to_owned()) };
                Region::answered(&page.state, harness.ctx().dirty, control, reply, |_| {});
            }
            harness.draw(&mut page);
            let shown = page.bound.error(UserLanguage).is_some();
            assert_eq!(shown, refused, "{answers:?}");
            page.leave();
        }
    }

    #[test]
    fn two_rows_refused_before_a_draw_are_both_spoken_each_in_its_words() {
        let (mut page, _fake, mut harness, _private) = ready("region-two");
        for control in [Control::LogOut, Control::Format] {
            let reply = (control, Err("no".to_owned()));
            page.state.borrow_mut().answers.push(reply);
        }
        page.state.borrow_mut().unread = Some("gone".to_owned());
        harness.draw(&mut page);
        assert_eq!(
            harness.ui.announcement().map(|(text, _)| text),
            Some("The language settings cannot be read: gone Cannot log out: no Not saved: no")
        );
    }

    /// M17f: a locale is called by its language and country, in the interface's language.
    #[test]
    fn a_language_is_named_as_people_know_it() {
        let entry = |locale: &str, language: &str, territory: &str| {
            format!("locale: {locale}      archive: /usr/lib/locale/locale-archive\n-----\n    title | x\n language | {language}\nterritory | {territory}\n")
        };
        let listing = [
            entry("it_IT.utf8", "Italian", "Italy"),
            entry("de_CH.utf8", "Swiss High German", "Switzerland"),
            entry("ca_ES.utf8", "Catalan", "Spain"),
            entry("ca_ES.utf8@vale", "Catalan", "Spain"),
        ]
        .join("\n");
        let all = "ca_ES.utf8\nca_ES.utf8@valencia\n";
        let names = language_names(&listing, all, |domain, word| {
            match (domain, word) {
                ("iso_639-3", "Italian") => "italiano",
                ("iso_639-3", "German") => "tedesco",
                ("iso_639-3", "Catalan") => "catalano",
                ("iso_3166-1", "Italy") => "Italia",
                ("iso_3166-1", "Switzerland") => "Svizzera",
                ("iso_3166-1", "Spain") => "Spagna",
                ("athanor-settings", "valencia") => "valenciano",
                _ => word,
            }
            .to_owned()
        });
        let name = |locale: &str| names.get(&normalised(locale)).map(String::as_str);
        assert_eq!(name("it_IT.utf8"), Some("Italiano (Italia)"));
        assert_eq!(name("de_CH.utf8"), Some("Tedesco (Svizzera)"));
        assert_eq!(name("ca_ES.utf8"), Some("Catalano (Spagna)"));
        assert_eq!(
            name("ca_ES.utf8@valencia"),
            Some("Catalano (Spagna, valenciano)")
        );
    }

    /// `locale -av` cuts a name at 15 characters; `locale -a` has it whole. The entries are as
    /// glibc 2.44 prints them.
    #[test]
    fn a_name_the_listing_cuts_is_found_by_the_whole_names() {
        let listing = "\
locale: be_BY.utf8@lati archive: /usr/lib/locale/locale-archive
-------------------------------------------------------------------------------
 language | Belarusian
territory | Belarus

locale: ca_ES.utf8@vale archive: /usr/lib/locale/locale-archive
-------------------------------------------------------------------------------
 language | Catalan
territory | Spain

locale: de_DE.iso885915 archive: /usr/lib/locale/locale-archive
-------------------------------------------------------------------------------
 language | German
territory | Germany

locale: uz_UZ.utf8@cyri archive: /usr/lib/locale/locale-archive
-------------------------------------------------------------------------------
 language | Uzbek
territory | Uzbekistan
";
        let all = "be_BY.utf8\nbe_BY.utf8@latin\nca_ES.utf8\nca_ES.utf8@valencia\n\
                   de_DE.iso885915@euro\nuz_UZ.utf8\nuz_UZ.utf8@cyrillic\n";
        let names = language_names(listing, all, |_, word| word.to_owned());
        let name = |locale: &str| names.get(&normalised(locale)).map(String::as_str);
        assert_eq!(
            name("be_BY.utf8@latin"),
            Some("Belarusian (Belarus, latin)")
        );
        assert_eq!(
            name("ca_ES.utf8@valencia"),
            Some("Catalan (Spain, valencia)")
        );
        assert_eq!(name("de_DE.iso885915@euro"), Some("German (Germany, euro)"));
        assert_eq!(
            name("uz_UZ.utf8@cyrillic"),
            Some("Uzbek (Uzbekistan, cyrillic)")
        );

        // Two locales that share the 15 characters: neither takes a name that may be the
        // other's.
        let all = "ca_ES.utf8@valencia\nca_ES.utf8@valenciano\n";
        let names = language_names(listing, all, |_, word| word.to_owned());
        assert!(!names.contains_key(&normalised("ca_ES.utf8@valencia")));
        assert!(!names.contains_key(&normalised("ca_ES.utf8@valenciano")));
        assert!(!names.contains_key(&normalised("ca_ES.utf8@vale")));
    }

    #[test]
    fn a_failed_read_or_listing_is_spoken_once_and_again_when_it_fails_again() {
        let private = testing::private(
            "region-spoken",
            &[("org.gnome.system.locale.gschema.xml", SCHEMA)],
            "/",
        );
        let fake = start("region-spoken");
        fake.deny.set(true);
        let mut page = Region::new(
            Some(fake.client.clone()),
            Some(fake.client.clone()),
            private.store(),
            Some(offered()),
        );
        let failed = || Some(Err("no locale".to_owned()));
        page.state.borrow_mut().offered = failed();
        let mut harness = Harness::new();
        // What a draw speaks, "-" for nothing.
        let spoken = |harness: &mut Harness, page: &mut Region| {
            harness.ui.announce("-", athanor_sal::Priority::Polite);
            harness.draw(page);
            harness
                .ui
                .announcement()
                .map(|(text, _)| text.to_owned())
                .unwrap_or_default()
        };
        let state = page.state.clone();
        for visit in ["first", "second"] {
            state.borrow_mut().offered = failed();
            let said = spoken(&mut harness, &mut page);
            assert_eq!(said, "The languages cannot be listed: no locale", "{visit}");
            pump(|| state.borrow().unread.is_some());
            let said = spoken(&mut harness, &mut page);
            assert!(
                said.starts_with("The language settings cannot be read: "),
                "{visit}: {said}"
            );
            assert_eq!(spoken(&mut harness, &mut page), "-", "not at every redraw");
            page.leave();
        }
    }

    #[test]
    fn names_that_could_not_be_read_are_read_again_at_the_next_visit() {
        let private = testing::private(
            "region-names",
            &[("org.gnome.system.locale.gschema.xml", SCHEMA)],
            "/",
        );
        let fake = start("region-names");
        let mut page = Region::new(
            Some(fake.client.clone()),
            Some(fake.client.clone()),
            private.store(),
            None,
        );
        page.namer = || Err("no names".to_owned());
        let mut harness = Harness::new();
        harness.draw(&mut page);
        let state = page.state.clone();
        pump(|| state.borrow().offered.is_some());
        assert!(
            matches!(state.borrow().offered, Some(Ok(_))),
            "the languages are listed"
        );

        page.leave();
        page.namer = || Ok([("x".to_owned(), "X".to_owned())].into());
        harness.draw(&mut page);
        pump(|| !state.borrow().names.is_empty());
    }

    #[test]
    fn names_are_ordered_as_the_language_collates_them() {
        athanor_i18n::use_time_and_collation_locale(c"it_IT.UTF-8").expect("the rig has it_IT");
        let offered = ["zu_ZA.utf8", "ee_GH.utf8"].map(|locale| Offered {
            locale: locale.to_owned(),
            complete: true,
        });
        let names = [("zu_ZA.utf8", "Zulu"), ("ee_GH.utf8", "Éwé")]
            .map(|(locale, name)| (normalised(locale), name.to_owned()))
            .into();
        let order: Vec<&str> = sorted(&offered, &names)
            .map(|each| each.locale.as_str())
            .collect();
        assert_eq!(order, ["ee_GH.utf8", "zu_ZA.utf8"]);
    }
}
