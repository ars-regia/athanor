//! The compositor's readers of the files Settings writes through athanor-sulphur-client, for the
//! round-trip test of athanor-fuzz-entries (`tests/round_trip.rs`, issue #2070): what each reader
//! made of a file, as its `Debug` text, and its warnings. A file the reader refuses is an `Err`.

/// `keyboard.toml` as `xkb_config::parse` reads it, with its warnings.
pub fn keyboard(text: &str) -> Result<(String, Vec<String>), String> {
    crate::xkb_config::parse(text)
        .map(|(settings, warnings)| (format!("{settings:?}"), warnings))
        .map_err(|refused| refused.to_string())
}

/// `accessibility.toml` as `magnifier_settings::parse` reads it, with its warnings.
pub fn accessibility(text: &str) -> Result<(String, Vec<String>), String> {
    crate::magnifier_settings::parse(text).map(|(zoom, warnings)| (format!("{zoom:?}"), warnings))
}

/// `bindings.toml` as `user_bindings::parse` reads it, with its warnings.
pub fn bindings(text: &str) -> Result<(String, Vec<String>), String> {
    crate::user_bindings::parse(text)
        .map(|(bindings, warnings)| (format!("{bindings:?}"), warnings))
}

/// `input.toml` as `input_settings::parse` reads it, with its warnings.
pub fn input(text: &str) -> Result<(String, Vec<String>), String> {
    crate::input_settings::parse(text).map(|(input, warnings)| (format!("{input:?}"), warnings))
}

/// `windows.toml` as `window_settings::parse` reads it, with its warnings.
pub fn windows(text: &str) -> Result<(String, Vec<String>), String> {
    crate::window_settings::parse(text)
        .map(|(windows, warnings)| (format!("{windows:?}"), warnings))
}
