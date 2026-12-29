//! `athanor-state-migrate`, run by `athanor-state-migrate.service` before `basic.target` of the
//! user manager:
//! 1. On accounts where `$XDG_STATE_HOME/athanor` is a link (#1380), moves the state entries
//!    into a real directory and exchanges it with the link.
//! 2. Moves the bar's configuration files (`favorites.toml`, `layout.toml`, `layout.toml.*`,
//!    `control-center.toml`) from `$XDG_CONFIG_HOME/athanor/` into
//!    `$XDG_CONFIG_HOME/athanor/bar/` (#1683), so `athanor-bar` can narrow its Landlock grant
//!    away from `$XDG_CONFIG_HOME/athanor`.
//!
//! The process confines itself before it writes: Landlock allows writes beneath the state home
//! (when migrating the state link) and beneath the configuration directory only. It adds no
//! second ruleset for TCP, as the other programs of the shell do: every Landlock layer denies
//! a move between two directories unless it grants it, a layer that handles only the network
//! included, so the move would be refused. The unit's `RestrictAddressFamilies=AF_UNIX` keeps
//! the process from TCP.

use std::error::Error;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

use athanor_unit::{dirs, journal, sandbox};
use nix::fcntl::{renameat2, RenameFlags, AT_FDCWD};

/// The name both directories share, under the state home and under the configuration home.
const NAME: &str = "athanor";
/// What the code and the approved documents place under `$XDG_STATE_HOME/athanor`: the bar's
/// first-session marker (`doc_shell.md` SH10), shelld's history and switch
/// (`doc_notification_center.md` NC3), the launcher's usage (`doc_launcher.md`), the control
/// center's marker (`doc_control_center.md` CC9), sessiond's reports (`doc_session.md` SN8),
/// the on-screen display's list of Bluetooth adapters (`doc_osd.md` OD12) and the first-run
/// marker (`doc_first_run.md`). A name absent from an account is skipped.
const STATE: [&str; 7] = [
    "layout-first-session",
    "shelld",
    "search",
    "control-center",
    "crash-reports",
    "osd",
    "first-run-applied",
];
/// The real directory while it is filled, beside the link whose name it takes.
const STAGING: &str = ".athanor.migrating";
/// Subdirectory under `$XDG_CONFIG_HOME/athanor` that holds the bar's configuration (#1683).
const BAR_DIR: &str = "bar";
/// Fixed bar configuration file names migrated from `$XDG_CONFIG_HOME/athanor/` to `bar/`.
const BAR_FILES: [&str; 3] = ["favorites.toml", "layout.toml", "control-center.toml"];

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// `$XDG_STATE_HOME/athanor` is a directory, or absent: nothing to do.
    NotALink,
    /// The link does not lead to `$XDG_CONFIG_HOME/athanor`, or leads nowhere: it is the
    /// user's own arrangement, or a configuration that was removed, and it is left alone.
    Elsewhere,
    /// The link is now a directory, which holds this many of [`STATE`].
    Moved(usize),
}

#[derive(Debug, Default, PartialEq, Eq)]
struct BarOutcome {
    moved: usize,
    kept_existing: usize,
}

#[derive(Debug, PartialEq, Eq)]
struct MigrationOutcome {
    state: Outcome,
    bar: BarOutcome,
}

enum StatePlan {
    NotALink,
    Elsewhere,
    Migrate,
}

fn main() -> ExitCode {
    athanor_unit::panic::install();
    journal::init();
    match run() {
        Ok(MigrationOutcome { state, bar }) => {
            match state {
                Outcome::NotALink => {
                    tracing::info!("the state directory is not a link; nothing moved");
                }
                Outcome::Elsewhere => {
                    tracing::warn!("the state directory is a link that does not lead to the configuration directory; left alone");
                }
                Outcome::Moved(entries) => {
                    tracing::info!(entries, "the state directory is a directory of its own now");
                }
            }
            if bar.moved > 0 || bar.kept_existing > 0 {
                tracing::info!(
                    moved = bar.moved,
                    kept_existing = bar.kept_existing,
                    "bar configuration migration finished"
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            tracing::error!("the migration did not finish: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<MigrationOutcome, Box<dyn Error>> {
    let state_home = xdg_home("XDG_STATE_HOME", ".local/state")?;
    let config_home = xdg_home("XDG_CONFIG_HOME", ".config")?;
    sandbox::ensure_single_threaded()?;
    confined(&state_home, &config_home)
}

/// `$<variable>` when it is absolute, else `below_home` under an absolute `$HOME`.
fn xdg_home(variable: &str, below_home: &str) -> Result<PathBuf, Box<dyn Error>> {
    let absolute = |name: &str| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute(variable)
        .or_else(|| absolute("HOME").map(|home| home.join(below_home)))
        .ok_or_else(|| format!("neither {variable} nor HOME is an absolute path").into())
}

fn is_layout_backup(name: &str) -> bool {
    name.strip_prefix("layout.toml.")
        .is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
}

fn bar_migration_candidates(config: &Path) -> Result<Vec<String>, Box<dyn Error>> {
    let entries = match fs::read_dir(config) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("{}: {err}", config.display()).into()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("{}: {err}", config.display()))?;
        let os_name = entry.file_name();
        let Some(name) = os_name.to_str() else {
            continue;
        };
        if BAR_FILES.contains(&name) || is_layout_backup(name) {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

/// Reads where the link leads and whether bar config files need moving, confines the calling
/// thread if any write is needed, then runs the migrations.
fn confined(state_home: &Path, config_home: &Path) -> Result<MigrationOutcome, Box<dyn Error>> {
    let link = state_home.join(NAME);
    let config = config_home.join(NAME);
    let state_plan = match fs::symlink_metadata(&link) {
        Ok(found) if found.file_type().is_symlink() => {
            // A link that leads nowhere canonicalises to an error: the configuration was removed,
            // and the unit that makes it again leaves a link this program moves at the next login.
            match (fs::canonicalize(&link), fs::canonicalize(&config)) {
                (Ok(leads_to), Ok(configuration)) if leads_to == configuration => {
                    StatePlan::Migrate
                }
                _ => StatePlan::Elsewhere,
            }
        }
        Ok(_) => StatePlan::NotALink,
        Err(err) if err.kind() == ErrorKind::NotFound => StatePlan::NotALink,
        Err(err) => return Err(format!("{}: {err}", link.display()).into()),
    };
    let bar_candidates = bar_migration_candidates(&config)?;
    let needs_state = matches!(state_plan, StatePlan::Migrate);
    let needs_bar = !bar_candidates.is_empty();
    if needs_state || needs_bar {
        let mut grants = Vec::new();
        if needs_state {
            grants.push(dirs::own_dir(state_home)?);
        }
        grants.push(dirs::own_dir(&config)?);
        sandbox::restrict_writes(&grants, &[])?;
    }
    let state = match state_plan {
        StatePlan::NotALink => Outcome::NotALink,
        StatePlan::Elsewhere => Outcome::Elsewhere,
        StatePlan::Migrate => Outcome::Moved(migrate(state_home, &config)?),
    };
    let bar = if needs_bar {
        migrate_bar_config(&config, &bar_candidates)?
    } else {
        BarOutcome::default()
    };
    Ok(MigrationOutcome { state, bar })
}

fn migrate_bar_config(config: &Path, candidates: &[String]) -> Result<BarOutcome, Box<dyn Error>> {
    let bar_dir = config.join(BAR_DIR);
    let mut moved: usize = 0;
    let mut kept_existing: usize = 0;
    for name in candidates {
        let old = config.join(name);
        let new = bar_dir.join(name);
        match fs::symlink_metadata(&new) {
            Ok(_) => {
                tracing::warn!(
                    old = %old.display(),
                    new = %new.display(),
                    "both old and new bar configuration files exist; keeping the new file and leaving the old file in place"
                );
                kept_existing = kept_existing.saturating_add(1);
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                match fs::create_dir(&bar_dir) {
                    Ok(()) => {}
                    Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(format!("{}: {err}", bar_dir.display()).into()),
                }
                fs::rename(&old, &new)
                    .map_err(|err| format!("{} to {}: {err}", old.display(), new.display()))?;
                moved = moved.saturating_add(1);
            }
            Err(err) => return Err(format!("{}: {err}", new.display()).into()),
        }
    }
    Ok(BarOutcome {
        moved,
        kept_existing,
    })
}

/// Moves each of [`STATE`] that `config` holds into a new directory beside the link, then
/// exchanges the two names and removes the link. The link stays in place until every entry has
/// moved, and a step that fails puts the entries back. One whose name the configuration
/// directory holds again is not put back: it stays in the staging directory, and the error
/// says so. A run killed part way leaves its entries there too, and the next run fills the
/// directory further.
fn migrate(state_home: &Path, config: &Path) -> Result<usize, Box<dyn Error>> {
    let link = state_home.join(NAME);
    let staging = state_home.join(STAGING);
    match fs::create_dir(&staging) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(err) => return Err(format!("{}: {err}", staging.display()).into()),
    }
    let exchanged = stage(config, &staging).and_then(|moved| {
        // A filesystem without RENAME_EXCHANGE refuses here, and the account keeps its link.
        renameat2(
            AT_FDCWD,
            &staging,
            AT_FDCWD,
            &link,
            RenameFlags::RENAME_EXCHANGE,
        )
        .map_err(|errno| {
            format!(
                "{} and {} cannot change places: {errno}",
                staging.display(),
                link.display()
            )
        })?;
        Ok(moved)
    });
    let moved = match exchanged {
        Ok(moved) => moved,
        Err(err) => {
            return Err(match put_back(config, &staging) {
                0 => err,
                left => format!(
                    "{err}; {left} of the state entries stay in {}",
                    staging.display()
                )
                .into(),
            });
        }
    };
    // The staging name holds the link now, and the directory is in place whatever happens here.
    fs::remove_file(&staging).map_err(|err| {
        format!("the state directory is a directory now, but the old link, at {}, was not removed: {err}", staging.display())
    })?;
    Ok(moved)
}

/// Moves the entries into `staging`, and counts those it holds afterwards.
fn stage(config: &Path, staging: &Path) -> Result<usize, Box<dyn Error>> {
    for name in STATE {
        let (from, to) = (config.join(name), staging.join(name));
        match fs::rename(&from, &to) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            // A run that was killed moved this directory, and a unit made it again through the
            // link. An empty one is dropped; one that holds entries is the user's to merge.
            Err(err) if err.kind() == ErrorKind::DirectoryNotEmpty => fs::remove_dir(&from).map_err(|removal| {
                format!(
                    "{} and {} both hold entries, and the first cannot be dropped ({removal}); merge them by hand",
                    from.display(),
                    to.display()
                )
            })?,
            Err(err) => return Err(format!("{} to {}: {err}", from.display(), to.display()).into()),
        }
    }
    Ok(STATE
        .iter()
        .filter(|name| staging.join(name).symlink_metadata().is_ok())
        .count())
}

/// After a step that failed: each entry in `staging` goes back where it was, and the empty
/// staging directory is removed. An entry whose name the configuration directory holds again
/// replaces nothing: it stays in `staging`, named in the journal, where the next run finds it.
/// The number of entries left there.
fn put_back(config: &Path, staging: &Path) -> usize {
    let left = STATE
        .iter()
        .filter(|name| {
            let (from, to) = (staging.join(name), config.join(name));
            if from.symlink_metadata().is_err() {
                return false;
            }
            let back = if to.symlink_metadata().is_ok() {
                Err(std::io::Error::from(ErrorKind::AlreadyExists))
            } else {
                fs::rename(&from, &to)
            };
            back.inspect_err(|error| {
                tracing::error!(%error, from = %from.display(), to = %to.display(), "a state entry could not be put back");
            })
            .is_err()
        })
        .count();
    if left == 0 {
        if let Err(error) = fs::remove_dir(staging) {
            tracing::warn!(%error, staging = %staging.display(), "the staging directory is left in place");
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::process::Command;

    const CHILD: &str = "ATHANOR_STATE_MIGRATE_CHILD";
    const BAR_CHILD: &str = "ATHANOR_STATE_MIGRATE_BAR_CHILD";
    const BAR_BOTH_CHILD: &str = "ATHANOR_STATE_MIGRATE_BAR_BOTH_CHILD";

    /// A home with a configuration directory that holds state, configuration and a file of the
    /// user's, and no state directory yet.
    fn home(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = env::temp_dir().join(format!(
            "athanor-state-migrate-{name}-{}",
            std::process::id()
        ));
        let _absent = fs::remove_dir_all(&base);
        let (state_home, config_home) = (base.join(".local/state"), base.join(".config"));
        let config = config_home.join(NAME);
        fs::create_dir_all(&state_home).expect("state home");
        fs::create_dir_all(config.join("search")).expect("search");
        fs::create_dir_all(config.join("shelld")).expect("shelld");
        fs::create_dir_all(config.join("sulphur")).expect("sulphur");
        fs::create_dir_all(config.join("osd")).expect("osd");
        fs::write(config.join("osd/airplane"), "/org/bluez/hci0\n").expect("adapters");
        fs::write(config.join("search/usage.json"), "{}").expect("usage");
        fs::write(config.join("layout-first-session"), "wide").expect("marker");
        fs::write(config.join("favorites.toml"), "schema = 1\n").expect("favorites");
        fs::write(config.join("sulphur/input.toml"), "schema = 1\n").expect("store");
        fs::write(config.join("own.env"), "A=1\n").expect("the user's file");
        (base, state_home, config_home)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("name")
            })
            .collect();
        names.sort();
        names
    }

    fn assert_migrated(state_home: &Path, config_home: &Path) {
        let state = state_home.join(NAME);
        assert!(
            state.symlink_metadata().expect("state").is_dir(),
            "a directory, not a link"
        );
        assert_eq!(
            names(&state),
            ["layout-first-session", "osd", "search", "shelld"]
        );
        assert_eq!(
            fs::read_to_string(state.join("search/usage.json")).expect("usage"),
            "{}"
        );
        assert_eq!(
            fs::read_to_string(state.join("osd/airplane")).expect("adapters"),
            "/org/bluez/hci0\n"
        );
        assert_eq!(
            names(&config_home.join(NAME)),
            ["favorites.toml", "own.env", "sulphur"]
        );
        assert_eq!(names(state_home), [NAME], "no staging directory is left");
    }

    /// Landlock binds the thread that applies it, so the test runs itself again as a child,
    /// which confines itself as `main` does.
    #[test]
    fn a_linked_state_directory_becomes_a_directory_under_the_ruleset() {
        let (base, state_home, config_home) = home("confined");
        symlink("../../.config/athanor", state_home.join(NAME)).expect("link");
        let out = Command::new(env::current_exe().expect("exe"))
            .args(["tests::child", "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, &base)
            .output()
            .expect("child");
        assert!(
            out.status.success(),
            "child: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let state = state_home.join(NAME);
        assert!(
            state.symlink_metadata().expect("state").is_dir(),
            "a directory, not a link"
        );
        assert_eq!(
            names(&state),
            ["layout-first-session", "osd", "search", "shelld"]
        );
        assert_eq!(
            names(&config_home.join(NAME)),
            ["bar", "own.env", "sulphur"]
        );
        assert_eq!(
            names(&config_home.join(NAME).join(BAR_DIR)),
            ["favorites.toml"]
        );
        assert_eq!(names(&state_home), [NAME], "no staging directory is left");
        assert!(!base.join("outside").exists());
        fs::remove_dir_all(base).expect("cleanup");
    }

    /// The confined half; it does nothing when the test above did not start it.
    #[test]
    fn child() {
        let Some(base) = env::var_os(CHILD).map(PathBuf::from) else {
            return;
        };
        let moved = confined(&base.join(".local/state"), &base.join(".config")).expect("confined");
        assert_eq!(
            moved,
            MigrationOutcome {
                state: Outcome::Moved(4),
                bar: BarOutcome {
                    moved: 1,
                    kept_existing: 0,
                },
            }
        );
        let refused =
            fs::write(base.join("outside"), b"x").expect_err("a write outside the grants");
        assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_directory_or_no_state_directory_is_left_alone() {
        let (base, state_home, config_home) = home("no-link");
        // Remove favorites.toml so this test exercises the pure no-op path.
        fs::remove_file(config_home.join(NAME).join("favorites.toml")).expect("remove");
        assert_eq!(
            confined(&state_home, &config_home).expect("absent"),
            MigrationOutcome {
                state: Outcome::NotALink,
                bar: BarOutcome::default(),
            }
        );
        assert!(!state_home.join(NAME).exists());
        assert!(!config_home.join(NAME).join(BAR_DIR).exists());
        // The migration already done: a directory with state in it.
        fs::create_dir_all(state_home.join(NAME).join("shelld")).expect("state");
        assert_eq!(
            confined(&state_home, &config_home).expect("directory"),
            MigrationOutcome {
                state: Outcome::NotALink,
                bar: BarOutcome::default(),
            }
        );
        assert_eq!(names(&state_home.join(NAME)), ["shelld"]);
        assert!(
            config_home.join(NAME).join("search/usage.json").exists(),
            "nothing moved"
        );
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn a_link_that_leads_elsewhere_or_nowhere_is_left_alone() {
        let (base, state_home, config_home) = home("elsewhere");
        fs::remove_file(config_home.join(NAME).join("favorites.toml")).expect("remove");
        let dotfiles = base.join("dotfiles");
        fs::create_dir_all(&dotfiles).expect("dotfiles");
        let link = state_home.join(NAME);
        for target in [dotfiles.clone(), base.join("missing")] {
            symlink(&target, &link).expect("link");
            assert_eq!(
                confined(&state_home, &config_home).expect("left"),
                MigrationOutcome {
                    state: Outcome::Elsewhere,
                    bar: BarOutcome::default(),
                }
            );
            assert_eq!(fs::read_link(&link).expect("still a link"), target);
            fs::remove_file(&link).expect("remove");
        }
        assert!(
            config_home.join(NAME).join("search/usage.json").exists(),
            "nothing moved"
        );
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn a_run_that_stopped_part_way_is_finished_by_the_next() {
        let (base, state_home, config_home) = home("resumed");
        let config = config_home.join(NAME);
        symlink("../../.config/athanor", state_home.join(NAME)).expect("link");
        // The first run moved `search` and stopped; a unit then made it again, empty.
        let staging = state_home.join(STAGING);
        fs::create_dir(&staging).expect("staging");
        fs::rename(config.join("search"), staging.join("search")).expect("moved");
        fs::create_dir(config.join("search")).expect("made again");
        assert_eq!(migrate(&state_home, &config).expect("resumed"), 4);
        assert_migrated(&state_home, &config_home);
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn two_copies_that_both_hold_files_stop_the_move_and_lose_nothing() {
        let (base, state_home, config_home) = home("collision");
        let config = config_home.join(NAME);
        symlink("../../.config/athanor", state_home.join(NAME)).expect("link");
        let staging = state_home.join(STAGING);
        fs::create_dir_all(staging.join("search")).expect("staging");
        fs::write(staging.join("search/usage.json"), "old").expect("moved earlier");
        let refused = migrate(&state_home, &config).expect_err("a collision");
        assert!(
            refused.to_string().contains("both hold entries"),
            "{refused}"
        );
        assert!(
            refused
                .to_string()
                .contains("1 of the state entries stay in"),
            "{refused}"
        );
        assert!(state_home
            .join(NAME)
            .symlink_metadata()
            .expect("link")
            .is_symlink());
        assert_eq!(
            fs::read_to_string(staging.join("search/usage.json")).expect("old"),
            "old"
        );
        assert_eq!(
            fs::read_to_string(config.join("search/usage.json")).expect("new"),
            "{}"
        );
        // What the run had moved before the collision is back in the configuration directory.
        assert!(config.join("layout-first-session").exists());
        assert!(!staging.join("layout-first-session").exists());
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn an_exchange_that_fails_puts_every_entry_back() {
        let (base, state_home, config_home) = home("no-exchange");
        let config = config_home.join(NAME);
        let before = names(&config);
        // No link to change places with: the exchange fails after the entries have moved.
        let refused = migrate(&state_home, &config).expect_err("no exchange");
        assert!(
            refused.to_string().contains("cannot change places"),
            "{refused}"
        );
        assert_eq!(names(&config), before);
        assert_eq!(
            fs::read_to_string(config.join("search/usage.json")).expect("usage"),
            "{}"
        );
        assert!(
            names(&state_home).is_empty(),
            "no staging directory is left"
        );
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn bar_config_old_only_moves_to_bar_subdir_even_when_state_is_a_directory() {
        let (base, state_home, config_home) = home("bar-old-only");
        fs::create_dir_all(state_home.join(NAME)).expect("state dir");
        let config = config_home.join(NAME);
        fs::write(config.join("layout.toml"), "schema = 1\npreset = \"bar\"\n").expect("layout");
        fs::write(config.join("layout.toml.2"), "schema = 2\n").expect("backup");
        fs::write(config.join("control-center.toml"), "schema = 1\n").expect("cc");

        let out = Command::new(env::current_exe().expect("exe"))
            .args([
                "tests::bar_child",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(BAR_CHILD, &base)
            .output()
            .expect("child");
        assert!(
            out.status.success(),
            "child: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let bar_dir = config.join(BAR_DIR);
        assert_eq!(
            names(&bar_dir),
            [
                "control-center.toml",
                "favorites.toml",
                "layout.toml",
                "layout.toml.2"
            ]
        );
        assert_eq!(
            fs::read_to_string(bar_dir.join("layout.toml")).expect("layout"),
            "schema = 1\npreset = \"bar\"\n"
        );
        assert_eq!(
            fs::read_to_string(bar_dir.join("layout.toml.2")).expect("backup"),
            "schema = 2\n"
        );
        assert!(!config.join("favorites.toml").exists());
        assert!(!config.join("layout.toml").exists());
        assert!(!config.join("layout.toml.2").exists());
        assert!(!config.join("control-center.toml").exists());
        assert!(config.join("own.env").exists());
        assert!(config.join("sulphur/input.toml").exists());
        assert!(!base.join("outside").exists());
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn bar_child() {
        let Some(base) = env::var_os(BAR_CHILD).map(PathBuf::from) else {
            return;
        };
        let outcome =
            confined(&base.join(".local/state"), &base.join(".config")).expect("confined");
        assert_eq!(
            outcome,
            MigrationOutcome {
                state: Outcome::NotALink,
                bar: BarOutcome {
                    moved: 4,
                    kept_existing: 0,
                },
            }
        );
        let refused =
            fs::write(base.join("outside"), b"x").expect_err("a write outside the grants");
        assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
    }

    #[test]
    fn bar_config_both_old_and_new_keeps_new_and_leaves_old() {
        let (base, state_home, config_home) = home("bar-both");
        fs::create_dir_all(state_home.join(NAME)).expect("state dir");
        let config = config_home.join(NAME);
        let bar_dir = config.join(BAR_DIR);
        fs::create_dir_all(&bar_dir).expect("bar dir");
        fs::write(config.join("layout.toml"), "old-layout\n").expect("old layout");
        fs::write(bar_dir.join("favorites.toml"), "new-favs\n").expect("new favs");
        fs::write(bar_dir.join("layout.toml"), "new-layout\n").expect("new layout");

        let out = Command::new(env::current_exe().expect("exe"))
            .args([
                "tests::bar_both_child",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(BAR_BOTH_CHILD, &base)
            .output()
            .expect("child");
        assert!(
            out.status.success(),
            "child: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            fs::read_to_string(bar_dir.join("favorites.toml")).expect("new favs"),
            "new-favs\n"
        );
        assert_eq!(
            fs::read_to_string(bar_dir.join("layout.toml")).expect("new layout"),
            "new-layout\n"
        );
        assert_eq!(
            fs::read_to_string(config.join("favorites.toml")).expect("old favs left"),
            "schema = 1\n"
        );
        assert_eq!(
            fs::read_to_string(config.join("layout.toml")).expect("old layout left"),
            "old-layout\n"
        );
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn bar_both_child() {
        let Some(base) = env::var_os(BAR_BOTH_CHILD).map(PathBuf::from) else {
            return;
        };
        let outcome =
            confined(&base.join(".local/state"), &base.join(".config")).expect("confined");
        assert_eq!(
            outcome,
            MigrationOutcome {
                state: Outcome::NotALink,
                bar: BarOutcome {
                    moved: 0,
                    kept_existing: 2,
                },
            }
        );
    }
}
