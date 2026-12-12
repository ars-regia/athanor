//! The variant alone, from the two keys that decide it: GNOME's `color-scheme` and
//! `high-contrast` (doc_visual_language.md, VL4). A trusted surface reads it with nothing else
//! of the user's appearance (doc_lock_and_prompts.md, LP14), as often as it needs to.
//!
//! GIO aborts the process on a schema or a key it cannot find, so each is looked up before it
//! is read; one that is missing keeps the value the caller last had.

use gio::prelude::*;

use crate::variant::Variant;

const SCHEME: (&str, &str) = ("org.gnome.desktop.interface", "color-scheme");
const CONTRAST: (&str, &str) = ("org.gnome.desktop.a11y.interface", "high-contrast");

/// The two keys, each `None` when the system lacks its schema or the key.
pub struct VariantKeys {
    scheme: Option<gio::Settings>,
    contrast: Option<gio::Settings>,
}

impl VariantKeys {
    /// The keys of the system's schemas, on the default backend, dconf in a session.
    pub fn system() -> VariantKeys {
        VariantKeys::from(gio::SettingsSchemaSource::default().as_ref(), None)
    }

    /// The keys `source` has, on `backend` (the default one when `None`).
    pub fn from(
        source: Option<&gio::SettingsSchemaSource>,
        backend: Option<&gio::SettingsBackend>,
    ) -> VariantKeys {
        let open = |(schema, key): (&str, &str)| {
            source
                .and_then(|source| source.lookup(schema, true))
                .filter(|found| found.has_key(key))
                .map(|found| gio::Settings::new_full(&found, backend, None::<&str>))
        };
        VariantKeys {
            scheme: open(SCHEME),
            contrast: open(CONTRAST),
        }
    }

    /// The variant the keys hold now; a missing key keeps its half of `last`.
    pub fn read(&self, last: Variant) -> Variant {
        let dark = self.scheme.as_ref().map_or(last.is_dark(), |settings| {
            settings.string(SCHEME.1) == "prefer-dark"
        });
        let high_contrast = self
            .contrast
            .as_ref()
            .map_or(last.is_high_contrast(), |settings| {
                settings.boolean(CONTRAST.1)
            });
        let base = if dark { Variant::Dark } else { Variant::Light };
        base.with_high_contrast(high_contrast)
    }
}
