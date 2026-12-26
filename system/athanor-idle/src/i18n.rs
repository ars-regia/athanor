//! The daemon's translations: one catalog for the life of the process, read by athanor-i18n.

use std::sync::OnceLock;

use athanor_i18n::Catalog;

/// The daemon's gettext domain: the name of its catalog under `/usr/share/locale`.
pub const DOMAIN: &str = "athanor-idle";

static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// Loads the catalog for the language of the environment, or else of the system. A catalog that
/// cannot be read is logged and the daemon speaks English.
pub fn init() {
    let catalog = Catalog::load(DOMAIN).unwrap_or_else(|(path, error)| {
        tracing::error!(%error, "cannot load translations ({})", path.display());
        Catalog::empty()
    });
    if CATALOG.set(catalog).is_err() {
        tracing::warn!("the translations were already loaded; the second load is ignored");
    }
}

/// Returns `msgid` translated in the daemon's catalog, or `msgid` when no catalog is loaded.
pub fn tr(msgid: &str) -> String {
    CATALOG.get_or_init(Catalog::empty).tr(msgid).to_string()
}
