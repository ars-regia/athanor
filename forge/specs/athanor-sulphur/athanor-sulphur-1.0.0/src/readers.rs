//! The compositor's readers of the files Settings writes through athanor-sulphur-client, for the
//! round-trip test of athanor-fuzz-entries (`tests/round_trip.rs`, issue #2070): what each reader
//! made of a file, as its `Debug` text, and the warnings of the store families' readers. A file
//! the reader refuses is an `Err`.

/// `xkb_config` as `xkb_config::parse` reads it.
pub fn xkb_config(text: &str) -> Result<String, String> {
    crate::xkb_config::parse(text)
        .map(|settings| format!("{settings:?}"))
        .map_err(|refused| refused.to_string())
}

/// `accessibility_zoom` as `screen_filter::parse_zoom` reads it.
pub fn accessibility_zoom(text: &str) -> Result<String, String> {
    crate::screen_filter::parse_zoom(text)
        .map(|zoom| format!("{zoom:?}"))
        .map_err(|refused| refused.to_string())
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
