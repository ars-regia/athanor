//! The chooser's translations: one catalog for the life of the process, read by
//! athanor-i18n, as the greeter does.

use std::sync::OnceLock;

use athanor_i18n::Catalog;
use athanor_sal::ControlNames;

pub const DOMAIN: &str = "athanor-layout-chooser";

static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// Loads the catalog for the language of the environment. A catalog that cannot be
/// read is logged and the chooser speaks English.
pub fn init() {
    let catalog = Catalog::load(DOMAIN).unwrap_or_else(|(path, err)| {
        tracing::error!(path = %path.display(), error = %err, "translations are unavailable");
        Catalog::empty()
    });
    let _already_set = CATALOG.set(catalog);
}

fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(Catalog::empty)
}

pub fn tr(msgid: &str) -> String {
    catalog().tr(msgid).to_string()
}

/// `msgid` with `{key}` replaced by `value`.
pub fn tr_with(msgid: &str, key: &str, value: &str) -> String {
    catalog().tr(msgid).replace(&format!("{{{key}}}"), value)
}

pub fn is_rtl() -> bool {
    static RTL: OnceLock<bool> = OnceLock::new();
    *RTL.get_or_init(|| {
        athanor_i18n::is_rtl(DOMAIN).unwrap_or_else(|(path, err)| {
            tracing::error!(path = %path.display(), error = %err, "translations are unavailable");
            false
        })
    })
}

/// The names the toolkit's own controls are read by, in the interface's language.
pub fn control_names() -> ControlNames {
    ControlNames {
        minimize: tr("Minimize"),
        minimize_description: tr("Minimize the window"),
        close: tr("Close"),
        close_description: tr("Close the window"),
        cut: tr("Cut"),
        copy: tr("Copy"),
        paste: tr("Paste"),
        delete: tr("Delete"),
        select_all: tr("Select All"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_toolkits_controls_are_named_in_italian() {
        // Every field, so that a name Sal adds does not compile until it is listed here.
        let athanor_sal::ControlNames {
            minimize,
            minimize_description,
            close,
            close_description,
            cut,
            copy,
            paste,
            delete,
            select_all,
        } = super::control_names();
        let po = include_str!("../po/it.po");
        // With no catalog loaded each name is its msgid.
        for (name, msgid) in [
            (minimize, "Minimize"),
            (minimize_description, "Minimize the window"),
            (close, "Close"),
            (close_description, "Close the window"),
            (cut, "Cut"),
            (copy, "Copy"),
            (paste, "Paste"),
            (delete, "Delete"),
            (select_all, "Select All"),
        ] {
            assert_eq!(name, msgid);
            let line = format!("msgid \"{msgid}\"");
            let entry = po
                .split("\n\n")
                .find(|entry| entry.lines().any(|at| at == line));
            assert!(
                entry.is_some_and(|entry| {
                    let fuzzy = |at: &str| at.starts_with("#,") && at.contains("fuzzy");
                    let text = |at: &str| at.starts_with("msgstr \"") && at != "msgstr \"\"";
                    entry.lines().any(text) && !entry.lines().any(fuzzy)
                }),
                "no Italian for {msgid:?}"
            );
        }
    }
}
