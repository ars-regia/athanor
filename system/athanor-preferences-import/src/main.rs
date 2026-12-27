//! `athanor-preferences-import`, run once per graphical session by
//! `athanor-preferences-import.service` before Sulphur (ADR-0150 points 6 to 8): it imports the
//! user's COSMIC preferences into the preference store, once per user, and writes its record.
//! The import is `athanor_sulphur_client::import`; this binary only confines the process and
//! reports the outcome.
//!
//! The unit sets no sandboxing directive that makes a user namespace under the per-user
//! manager, so the process confines itself before it reads anything: Landlock allows writes
//! beneath the store's directory and its appearance subdirectory only, each by the path a link
//! leads to, reads stay open (the COSMIC files, and the dotfiles a link may lead to), and TCP
//! is denied.

use std::error::Error;
use std::fs;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use athanor_sulphur_client::import::{self, Ran};
use athanor_sulphur_client::store::Store;
use athanor_sulphur_client::theme;
use athanor_unit::dirs::{self, Checked};
use athanor_unit::{journal, sandbox};

fn main() -> ExitCode {
    athanor_unit::panic::install();
    journal::init();
    match run() {
        Ok(Ran::Done) => {
            tracing::info!("the import record lists every family; nothing imported");
            ExitCode::SUCCESS
        }
        Ok(Ran::Recorded) => {
            tracing::info!("preferences imported and the record written");
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!("the import failed and wrote no record: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<Ran, Box<dyn Error>> {
    let store = Store::from_env()?;
    // The unit's ConfigurationDirectory= makes it; made here too for a run by hand. A dotfiles
    // tree may link the directory: the grant names the directory it leads to.
    let dir = store.dir_for_confinement()?;
    let grants = grants(&dir)?;
    sandbox::ensure_single_threaded()?;
    sandbox::restrict_writes(&grants, &[])?;
    sandbox::deny_tcp()?;
    Ok(import::run(&Store::at(dir))?)
}

/// The write grants: the store's directory `dir`, canonical, and the appearance subdirectory
/// by its canonical path when it exists, since a dotfiles tree may link it out of the store,
/// as the bar and the control center grant it (`theme::confinement_dir`). An absent one is
/// made by the import inside `dir`, which the first grant covers, and is not made here.
fn grants(dir: &Path) -> io::Result<Vec<Checked>> {
    let mut grants = vec![dirs::own_dir(dir)?];
    match fs::canonicalize(dir.join(theme::DIR)) {
        Ok(appearance) => grants.push(dirs::own_dir(&appearance)?),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    Ok(grants)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// An appearance subdirectory linked out of the store, as a dotfiles checkout links it,
    /// is written through the link once confined; the directory beside its target is not.
    /// A thread of its own, since Landlock stays.
    #[test]
    fn a_linked_appearance_directory_is_granted_where_it_leads() {
        let root =
            std::env::temp_dir().join(format!("athanor-import-grants-{}", std::process::id()));
        let (store, dotfiles, beside) = (
            root.join("sulphur"),
            root.join("dotfiles/appearance"),
            root.join("dotfiles/other"),
        );
        for dir in [&store, &dotfiles, &beside] {
            fs::create_dir_all(dir).expect("test directory");
        }
        let result = std::thread::spawn({
            let (store, beside) = (store.clone(), beside.clone());
            move || -> Result<(), String> {
                let absent = grants(&store).map_err(|err| err.to_string())?;
                if absent.len() != 1 {
                    return Err(format!("{} grants with no subdirectory", absent.len()));
                }
                std::os::unix::fs::symlink(&dotfiles, store.join(theme::DIR))
                    .map_err(|err| err.to_string())?;
                let grants = grants(&store).map_err(|err| err.to_string())?;
                sandbox::restrict_writes(&grants, &[]).map_err(|err| err.to_string())?;
                fs::write(store.join("import.toml"), "x").map_err(|err| format!("store: {err}"))?;
                let through: PathBuf = store.join(theme::DIR).join("appearance.toml");
                fs::write(through, "x").map_err(|err| format!("through the link: {err}"))?;
                match fs::write(beside.join("no"), "x") {
                    Err(err) if err.kind() == io::ErrorKind::PermissionDenied => Ok(()),
                    other => Err(format!("beside the link's target: {other:?}")),
                }
            }
        })
        .join();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(result.map_err(|_| "panic".to_owned()), Ok(Ok(())));
    }
}
