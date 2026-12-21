//! The logic of athanor-bar, with no GTK type (doc_bar.md, section 2, "Shared code"): what
//! each preset holds, what logind offers, the time zone, and the state of NetworkManager,
//! BlueZ and UPower, and the trust shield; the start every bar makes and its translations.
//! The binaries draw it.

pub mod a11y_filter;
pub mod bus;
pub mod clock;
pub mod control_center;
pub mod dbusmenu;
pub mod i18n;
pub mod keyboard;
pub mod keyboard_aids;
pub mod logind;
pub mod magnifier;
pub mod night_light;
pub mod notices;
pub mod order;
pub mod popups;
pub mod power;
pub mod props;
pub mod reduced_motion;
pub mod screen_reader;
pub mod shield;
pub mod start;
pub mod tiling;
pub mod tray;

/// Until the other models move (control-center plan, Task 7), the modules that name
/// `athanor_bar::battery` keep their path.
pub use athanor_services::battery;

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// The preference store's subdirectory of `appearance.toml`, which the bar grants itself, is
    /// one the unit makes writable: `ConfigurationDirectory=athanor/sulphur/appearance` holds it.
    /// Neither its parent (`athanor`) nor the store's directory (`athanor/sulphur`) is declared.
    #[test]
    fn the_unit_makes_the_appearance_directory_of_the_store_writable() {
        let unit = include_str!("../data/athanor-bar.service");
        let declared: Vec<&str> = unit
            .lines()
            .filter_map(|line| line.strip_prefix("ConfigurationDirectory="))
            .flat_map(str::split_whitespace)
            .collect();
        let store = Path::new(athanor_sulphur_client::store::RELATIVE);
        let appearance = store.join(athanor_sulphur_client::theme::DIR);
        assert!(
            declared
                .iter()
                .any(|name| appearance.starts_with(name)),
            "{declared:?}"
        );
        for name in &declared {
            assert!(
                !store.starts_with(name),
                "ConfigurationDirectory={name} covers the preference store {store:?}"
            );
        }
    }

    /// The theme directories main.rs grants are ones the unit makes writable: under
    /// ProtectHome=read-only, only its configuration directories are.
    #[test]
    fn the_unit_declares_every_theme_directory_as_a_configuration_directory() {
        let unit = include_str!("../data/athanor-bar.service");
        let declared: Vec<&str> = unit
            .lines()
            .filter_map(|line| line.strip_prefix("ConfigurationDirectory="))
            .flat_map(str::split_whitespace)
            .collect();
        for dir in athanor_sulphur_client::theme::theme_dirs_in(Path::new("cosmic")) {
            assert!(
                declared.iter().any(|name| Path::new(name) == dir),
                "{declared:?} lacks {dir:?}"
            );
        }
    }
}
