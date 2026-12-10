//! `athanor-a11y toggle screen-reader`: flips the key and exits (doc_accessibility.md, AX3). It
//! writes nothing on `org.a11y.Status`, which has no screen-reader property from at-spi2-core
//! 2.61.

use gio::prelude::*;

use crate::KEY;

/// Flips the key on `settings`, waits until the backend has written it, and returns its new
/// value.
pub fn flip(settings: &gio::Settings) -> Result<bool, glib::BoolError> {
    let on = !settings.boolean(KEY);
    settings.set_boolean(KEY, on)?;
    // dconf writes asynchronously: a process that exits first can lose the write.
    gio::Settings::sync();
    Ok(on)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn flips_false_to_true_and_true_to_false() {
        glib::MainContext::new()
            .with_thread_default(|| {
                let key = testing::key(false);
                assert!(flip(&key).expect("written"));
                assert!(key.boolean(KEY));
                assert!(!flip(&key).expect("written"));
                assert!(!key.boolean(KEY));
            })
            .expect("the context");
    }
}
