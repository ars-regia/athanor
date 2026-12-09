//! The agent's translations: one catalog for the life of the process, read by athanor-i18n.

use std::sync::OnceLock;

use athanor_i18n::Catalog;

/// The agent's gettext domain: the name of its catalog under `/usr/share/locale`.
pub const DOMAIN: &str = "athanor-polkit-agent";

static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// Loads the catalog for the language of the environment. A catalog that cannot be read is
/// logged and the agent speaks English.
pub fn init() {
    let catalog = Catalog::load(DOMAIN).unwrap_or_else(|(path, err)| {
        eprintln!(
            "<3>athanor-polkit-agent: cannot load translations ({}): {err}",
            path.display()
        );
        Catalog::empty()
    });
    if CATALOG.set(catalog).is_err() {
        eprintln!("<4>athanor-polkit-agent: the translations were already loaded; the second load is ignored");
    }
}

fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(Catalog::empty)
}

/// Returns `msgid` translated in the agent's catalog, or `msgid` when no catalog is loaded.
pub fn tr(msgid: &str) -> String {
    catalog().tr(msgid).to_string()
}

/// `msgid` translated, with `{key}` replaced by `value`.
pub fn tr_with(msgid: &str, key: &str, value: &str) -> String {
    tr(msgid).replace(&format!("{{{key}}}"), value)
}

/// Whether the agent's catalog is written right-to-left.
pub fn is_rtl() -> bool {
    static RTL: OnceLock<bool> = OnceLock::new();
    *RTL.get_or_init(|| {
        athanor_i18n::is_rtl(DOMAIN).unwrap_or_else(|(path, err)| {
            eprintln!(
                "<3>athanor-polkit-agent: cannot load translations ({}): {err}",
                path.display()
            );
            false
        })
    })
}
