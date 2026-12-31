//! The shell's models of system services (doc_control_center.md, CC3). Each model speaks
//! D-Bus through `zbus` on a Tokio runtime of its own thread and publishes a typed state on a
//! `tokio::sync::watch` channel, so a GTK process awaits it from GLib's main context and no
//! reply is ever decoded on the thread that draws. The crate links no toolkit (doc_shell.md,
//! SH4): a headless program can use it without GLib.
//!
//! Every model takes the runtime's [`tokio::runtime::Handle`] as an argument and never looks
//! for an ambient one, so code running outside the runtime fails to compile instead of
//! aborting at run time.
//!
//! Each model is a cargo feature, all on by default (#2075). `Services`, which starts the
//! models the pages draw, needs `audio`, `battery`, `bluetooth`, `media` and `network`.

#[cfg(feature = "agents")]
pub mod agents;
#[cfg(all(feature = "bluetooth", feature = "network"))]
pub mod airplane;
#[cfg(feature = "audio")]
pub mod audio;
#[cfg(feature = "battery")]
pub mod battery;
#[cfg(feature = "bluetooth")]
pub mod bluetooth;
#[cfg(any(
    feature = "battery",
    feature = "bluetooth",
    feature = "media",
    feature = "network",
    feature = "udisks",
    feature = "usbguard"
))]
mod client;
#[cfg(feature = "bluetooth")]
#[cfg(feature = "agents")]
#[cfg(test)]
mod fake_bluez;
#[cfg(feature = "audio")]
pub mod headset;
#[cfg(feature = "logind")]
pub mod logind;
#[cfg(feature = "media")]
pub mod media;
pub mod mirror;
#[cfg(feature = "network")]
pub mod network;
pub mod props;
#[cfg(any(
    feature = "battery",
    feature = "bluetooth",
    feature = "logind",
    feature = "media",
    feature = "network",
    feature = "udisks",
    feature = "usbguard"
))]
mod reopen;
mod retry;
#[cfg(feature = "bluetooth")]
pub mod rfkill;
pub mod runtime;
#[cfg(all(
    feature = "audio",
    feature = "battery",
    feature = "bluetooth",
    feature = "media",
    feature = "network"
))]
mod services;
#[cfg(feature = "udisks")]
pub mod udisks;
#[cfg(feature = "usbguard")]
pub mod usbguard;

pub use runtime::{Bus, Buses, Runtime};
#[cfg(all(
    feature = "audio",
    feature = "battery",
    feature = "bluetooth",
    feature = "media",
    feature = "network"
))]
pub use services::Services;

#[cfg(test)]
mod testbus;

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::{fs, io};

    /// The sources of the crate's models, without the test helpers.
    fn sources(dir: &Path, out: &mut Vec<(String, String)>) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                sources(&path, out)?;
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && path.file_name().is_some_and(|name| name != "testbus.rs")
            {
                out.push((path.display().to_string(), fs::read_to_string(&path)?));
            }
        }
        Ok(())
    }

    /// The lines of the models for which `wrong` holds, each with its file.
    fn models_lines(wrong: impl Fn(&str) -> bool) -> Vec<String> {
        let mut files = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        )
        .expect("src");
        assert!(files.len() >= 3, "the scan found the crate's sources");
        let mut found = Vec::new();
        for (file, text) in files {
            // Tests may use the runtime they run on; only the code before them is a model.
            let code = text.split("#[cfg(test)]").next().unwrap_or_default();
            for line in code.lines().filter(|l| !l.trim_start().starts_with("//")) {
                if wrong(line) {
                    found.push(format!("{file}: {}", line.trim()));
                }
            }
        }
        found
    }

    /// CC3: a model takes the runtime's handle. An ambient lookup, or a spawn that relies on
    /// one, aborts the process when a GTK callback reaches it outside the runtime.
    #[test]
    fn no_model_looks_up_the_ambient_runtime() {
        let found =
            models_lines(|line| line.contains("Handle::current") || line.contains("tokio::spawn"));
        assert!(found.is_empty(), "{found:?}");
    }

    /// A model asks `Buses` for its connection each time it needs one, which opens a closed one
    /// again; one it opened or kept itself would stay closed.
    #[test]
    fn only_buses_opens_and_keeps_a_connection() {
        let own = |line: &str| {
            [
                "Connection::system",
                "Connection::session",
                "OnceCell<Connection>",
            ]
            .iter()
            .any(|kept| line.contains(kept))
        };
        assert!(own("    system: OnceCell<Connection>,"));
        // runtime.rs holds `Buses`, whose two openings show that the scan reads the code.
        let (buses, models): (Vec<_>, Vec<_>) = models_lines(own)
            .into_iter()
            .partition(|line| line.contains("/runtime.rs: "));
        assert_eq!(buses.len(), 2, "{buses:?}");
        assert!(models.is_empty(), "{models:?}");
    }
}
