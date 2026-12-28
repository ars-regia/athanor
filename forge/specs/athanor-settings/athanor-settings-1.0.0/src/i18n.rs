//! Settings' translations: one catalog for the life of the process, read by athanor-i18n, and
//! handed to athanor-settings-core so that the registry's titles and keywords speak it too.

use std::sync::OnceLock;

use athanor_i18n::Catalog;
use athanor_sal::ControlNames;

pub const DOMAIN: &str = "athanor-settings";

static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// Loads the catalog for the language of the environment. A catalog that cannot be read is
/// logged and Settings speaks English.
pub fn init() {
    let catalog = CATALOG.get_or_init(|| {
        Catalog::load(DOMAIN).unwrap_or_else(|(path, err)| {
            tracing::error!(path = %path.display(), error = %err, "translations are unavailable");
            Catalog::empty()
        })
    });
    let _first = athanor_settings_core::i18n::set_catalog(catalog);
    athanor_controls::i18n::set_catalog(catalog);
}

fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(Catalog::empty)
}

pub fn tr(msgid: &str) -> String {
    catalog().tr(msgid).to_string()
}

/// Marks `msgid` for the template, to be translated where it is used.
pub const fn msgid(msgid: &'static str) -> &'static str {
    msgid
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

pub fn is_rtl() -> bool {
    static RTL: OnceLock<bool> = OnceLock::new();
    *RTL.get_or_init(|| {
        athanor_i18n::is_rtl(DOMAIN).unwrap_or_else(|(path, err)| {
            tracing::error!(path = %path.display(), error = %err, "translations are unavailable");
            false
        })
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_toolkits_controls_are_named_in_italian() {
        let po = include_str!("../po/it.po");
        for name in [
            "Minimize",
            "Minimize the window",
            "Close",
            "Close the window",
            "Cut",
            "Copy",
            "Paste",
            "Delete",
            "Select All",
        ] {
            let entry = format!("msgid \"{name}\"\nmsgstr \"");
            let text = po.split_once(&entry).map(|(_, rest)| rest.lines().next());
            assert!(
                text.flatten().is_some_and(|line| line.len() > 1),
                "no Italian for {name:?}"
            );
        }
    }
}
