//! The launcher's translations: one catalog for the life of the process, read by athanor-i18n,
//! as the greeter and the bar do.

use std::sync::OnceLock;

use athanor_i18n::Catalog;
use athanor_sal::ControlNames;

pub const DOMAIN: &str = "athanor-launcher";

static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// Loads the catalog for the language of the environment. A catalog that cannot be
/// read is logged and the launcher speaks English.
pub fn init() {
    let catalog = Catalog::load(DOMAIN).unwrap_or_else(|(path, err)| {
        tracing::error!(path = %path.display(), error = %err, "translations are unavailable");
        Catalog::empty()
    });
    if CATALOG.set(catalog).is_err() {
        tracing::warn!("the translations were already loaded; the second load is ignored");
    }
    // The preview speaks through the same catalog.
    athanor_preview::set_catalog(self::catalog());
    // And the shared notification of a failed start.
    athanor_apps::i18n::set_catalog(self::catalog());
}

fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(Catalog::empty)
}

pub fn tr(msgid: &str) -> String {
    catalog().tr(msgid).to_string()
}

/// The translation of `msgid` with `{key}` replaced by `value`. Translators move the
/// placeholder freely; a value is never part of a message id.
pub fn tr_with(msgid: &str, key: &str, value: &str) -> String {
    catalog().tr(msgid).replace(&format!("{{{key}}}"), value)
}

/// The names of the controls the toolkit adds to a surface with a field, in this language.
pub fn control_names() -> ControlNames {
    controls(catalog())
}

fn controls(catalog: &Catalog) -> ControlNames {
    let tr = |msgid: &str| catalog.tr(msgid).to_string();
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
    use super::*;

    #[test]
    fn in_italian_no_name_of_the_toolkits_controls_is_english() {
        let po = concat!(env!("CARGO_MANIFEST_DIR"), "/po/it.po");
        let compiled = std::process::Command::new("msgfmt")
            .args(["--check", "--output-file=-", po])
            .output()
            .expect("msgfmt on PATH");
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let italian = Catalog::parse(&compiled.stdout).expect("a catalogue");
        let all = |names: ControlNames| {
            [
                names.minimize,
                names.minimize_description,
                names.close,
                names.close_description,
                names.cut,
                names.copy,
                names.paste,
                names.delete,
                names.select_all,
            ]
        };
        for (english, translated) in all(ControlNames::default())
            .into_iter()
            .zip(all(controls(&italian)))
        {
            assert_ne!(translated, english);
        }
    }
}
