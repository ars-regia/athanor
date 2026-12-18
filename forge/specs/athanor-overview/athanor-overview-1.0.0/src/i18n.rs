//! The overview's translations: one catalog for the life of the process, read by athanor-i18n.

use std::sync::OnceLock;

use athanor_i18n::Catalog;

/// The catalog's gettext domain.
pub const DOMAIN: &str = "athanor-overview";

static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// Loads the catalog for the language of the environment, and its direction, before the
/// Landlock ruleset (main.rs). A catalog that cannot be read is logged and the overview speaks
/// English.
pub fn init() {
    let catalog = Catalog::load(DOMAIN).unwrap_or_else(|(path, err)| {
        tracing::error!(path = %path.display(), error = %err, "translations are unavailable");
        Catalog::empty()
    });
    if CATALOG.set(catalog).is_err() {
        tracing::warn!("the translations were already loaded; the second load is ignored");
    }
    // athanor-apps' strings are in this catalog too (POTFILES.in).
    athanor_apps::i18n::set_catalog(self::catalog());
    // athanor_i18n::is_rtl reads the catalog file again, which the ruleset may not grant later.
    is_rtl();
}

fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(Catalog::empty)
}

/// `msgid` translated.
pub fn tr(msgid: &str) -> String {
    catalog().tr(msgid).to_string()
}

/// `msgid` translated, with each `{key}` of `values` replaced by its value in one pass over the
/// translation: a value is never read again, so a title that holds `{application}` stays as
/// it is.
pub fn tr_fill(msgid: &str, values: &[(&str, &str)]) -> String {
    let template = tr(msgid);
    let mut out = String::with_capacity(template.len());
    let mut rest = template.as_str();
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let filled = values.iter().find_map(|(key, value)| {
            let tail = after.strip_prefix(key)?.strip_prefix('}')?;
            Some((value, tail))
        });
        match filled {
            Some((value, tail)) => {
                out.push_str(value);
                rest = tail;
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether the language of the environment is written right to left.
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
    use super::*;

    #[test]
    fn a_value_is_filled_once_and_never_read_again() {
        assert_eq!(
            tr_fill(
                "{title}, {application}",
                &[("title", "{application}"), ("application", "Files")]
            ),
            "{application}, Files"
        );
        assert_eq!(tr_fill("{unknown} stays", &[]), "{unknown} stays");
    }
}
