//! The variant alone, from the two keys that decide it: GNOME's `color-scheme` and
//! `high-contrast` (doc_visual_language.md, VL4). A trusted surface reads it with nothing else
//! of the user's appearance (doc_lock_and_prompts.md, LP14), as often as it needs to.
//!
//! The keys are read from dconf without GIO (`crate::dconf`, #1877), the databases again at
//! each read; a schema or key the system lacks keeps the value the caller last had.

use crate::dconf::{Store, Value};
use crate::variant::Variant;

const SCHEME: (&str, &str) = ("org.gnome.desktop.interface", "color-scheme");
const CONTRAST: (&str, &str) = ("org.gnome.desktop.a11y.interface", "high-contrast");

/// The two keys, read from a store of schemas and databases.
pub struct VariantKeys {
    store: Store,
}

impl VariantKeys {
    /// The keys of the system's schemas, in the user's dconf databases.
    pub fn system() -> VariantKeys {
        VariantKeys::from(Store::system())
    }

    /// The keys `store` has: the system's, or a test's fixture.
    pub fn from(store: Store) -> VariantKeys {
        VariantKeys { store }
    }

    /// The variant the keys hold now; a missing key keeps its half of `last`. A database that
    /// cannot be read holds nothing: its keys read as their defaults.
    pub fn read(&self, last: Variant) -> Variant {
        let now = self.store.snapshot();
        let value = |(schema, key): (&str, &str)| now.read(&self.store.schema(schema)?, key);
        let dark = match value(SCHEME) {
            Some(Value::Text(scheme)) => scheme == "prefer-dark",
            _ => last.is_dark(),
        };
        let high_contrast = match value(CONTRAST) {
            Some(Value::Flag(on)) => on,
            _ => last.is_high_contrast(),
        };
        let base = if dark { Variant::Dark } else { Variant::Light };
        base.with_high_contrast(high_contrast)
    }
}
