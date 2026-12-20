//! athanor-settings: Settings (doc_settings.md). Inside `athanor-settings.service` it owns
//! `os.athanor.Settings1` and opens its window at the first `Show`, or at the target a crashed
//! run left in its state file, and stays when the window closes, to open the next at the next
//! `Show` (SE5). Started anywhere else, by the bar's application unit or a
//! command line, it forwards `--show=<target>` to that name and exits (SE4).

mod bus;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use athanor_sal::driver;
use athanor_services::audio::ClientIdentity;
use athanor_services::battery::BACKLIGHT_ROOT;
use athanor_services::Runtime;
use athanor_settings::window::{self, First, Settings};
use athanor_settings::{i18n, info, look};
use athanor_settings_core::registry::Registry;
use athanor_settings_core::target;
use athanor_settings_core::window_state;
use athanor_style::appearance::Appearance;
use athanor_sulphur_client::glib_loop::GlibSource;
use athanor_sulphur_client::keyboard;
use athanor_sulphur_client::store::Store;
use athanor_unit::dirs::{self, Checked, Dirs};
use athanor_unit::{journal, sandbox};

const UNIT: &str = "athanor-settings.service";
/// The argument of the unit's `ExecStopPost=`.
const STOPPED: &str = "--stopped";

/// Whether `/proc/self/cgroup` puts this process in Settings' unit: the last component of its
/// unified-hierarchy path.
fn in_unit(cgroup: &str) -> bool {
    cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))
        .and_then(|path| path.trim_end().rsplit('/').next())
        == Some(UNIT)
}

/// The target of `--show=<target>`, or the argument that is not one, as text. An argument
/// that is not UTF-8 is not one: `env::args` would panic on it.
fn show_target(args: impl IntoIterator<Item = OsString>) -> Result<String, String> {
    let args = args
        .into_iter()
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| arg.to_string_lossy().into_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    target::from_args(args)
}

fn forward() -> ExitCode {
    let target = match show_target(env::args_os().skip(1)) {
        Ok(target) => target,
        Err(argument) => {
            tracing::error!(%argument, "usage: athanor-settings [--show=<target>]");
            return ExitCode::from(2);
        }
    };
    let token = env::var("XDG_ACTIVATION_TOKEN").ok();
    match bus::forward(&target, token.as_deref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "cannot reach {}", bus::NAME);
            ExitCode::FAILURE
        }
    }
}

/// `ExecStopPost=`: a run that ended well, its unit stopped, leaves no window to reopen; a run that failed keeps its state for the restart (SE5). A stop that
/// also kills this process, a SIGKILL of the whole unit say, leaves the state, and the next
/// start reopens the page as after a crash. A clear that fails is logged and still exits 0:
/// a failed `ExecStopPost=` would fail the run, and `Restart=on-failure` would bring the
/// window back. It runs before every other step of `main`, which could fail, and
/// needs only the directory systemd names in `RUNTIME_DIRECTORY`.
fn stopped(service_result: Option<&str>, runtime_directory: Option<&str>) -> ExitCode {
    if service_result != Some("success") {
        return ExitCode::SUCCESS;
    }
    let dir = runtime_directory.and_then(|dirs| {
        dirs.split(':')
            .map(PathBuf::from)
            .find(|dir| dir.ends_with("athanor-settings"))
    });
    let cleared = match dir {
        Some(dir) => window_state::clear(&dir),
        None => Err(io::Error::other(
            "RUNTIME_DIRECTORY names no athanor-settings",
        )),
    };
    if let Err(error) = cleared {
        tracing::error!(%error, "cannot clear the window state; the next start reopens it");
    }
    ExitCode::SUCCESS
}

/// `$XDG_DATA_HOME` per XDG Base Directory Specification: `XDG_DATA_HOME` if absolute, else
/// `$HOME/.local/share`.
fn data_home(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let absolute = |name: &str| var(name).map(PathBuf::from).filter(|dir| dir.is_absolute());
    absolute("XDG_DATA_HOME").or_else(|| absolute("HOME").map(|home| home.join(".local/share")))
}

/// The user configuration and data directories SE6 grants for writing (`doc_settings.md:68-70`),
/// besides the directory of `xkb_config`, which `keyboard_grant` grants narrower.
/// The preference store directory comes from `athanor_sulphur_client::store::Store` (ADR-0150).
/// `$XDG_CONFIG_HOME/autostart` (`doc_settings.md:71`), a persistence path of TM3, is not
/// granted yet: its grant comes back with the Autostart page that writes there (SD10).
fn se6_write_dirs(dirs: &Dirs, data_home: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = vec![dirs.config.join("athanor")];
    if let Some(data) = data_home {
        paths.push(data.join("backgrounds"));
    }
    paths
}

/// Creates each of `paths` that is missing, as `Store::dir_for_confinement` creates the store
/// (mode 0755, its missing parents included), so that Landlock has a directory to grant for a
/// user who has none yet: once confined, Settings could not create it. Inside the unit,
/// `ConfigurationDirectory=` and `ExecStartPre=` have made them already; this covers a run
/// outside it. One that cannot be created is reported and stays ungranted, as
/// `dirs::existing` skips a missing path: the grant never widens to a parent.
fn create_se6_dirs(paths: &[PathBuf]) {
    for path in paths {
        if let Err(error) = fs::DirBuilder::new().recursive(true).mode(0o755).create(path) {
            let error = dirs::not_granted(path, error);
            tracing::warn!(%error, "cannot create an SE6 directory");
        }
    }
}

/// The directory of the user's `xkb_config` (`keyboard::dir`), checked, for SE6's grant of the
/// file Sulphur reads there: `keyboard::write` replaces it by a rename in that directory, so it
/// is granted the rights that takes beneath it (`sandbox::restrict_writes_and_replace`), and
/// nothing beside it. It is never
/// created here: one that is missing or fails the check is not granted, with a warning, and the
/// Keyboard page's writes fail until a start that finds it (`athanor-osd.service` makes it).
fn keyboard_grant(dir: Option<PathBuf>) -> Vec<Checked> {
    let Some(dir) = dir else {
        tracing::warn!("no configuration home; the keyboard settings cannot be saved");
        return Vec::new();
    };
    match dirs::own_dir(&dir) {
        Ok(checked) => vec![checked],
        Err(error) => {
            let error = dirs::not_granted(&dir, error);
            tracing::warn!(%error, "the keyboard settings cannot be saved until the next start");
            Vec::new()
        }
    }
}

fn main() -> ExitCode {
    athanor_unit::panic::install();
    journal::init();
    if env::args_os().nth(1).is_some_and(|arg| arg == STOPPED) {
        return stopped(
            env::var("SERVICE_RESULT").ok().as_deref(),
            env::var("RUNTIME_DIRECTORY").ok().as_deref(),
        );
    }
    // Before any toolkit or Wayland connection: the window runs only in its unit (SE4).
    match fs::read_to_string("/proc/self/cgroup") {
        Ok(cgroup) if in_unit(&cgroup) => {}
        Ok(_) => return forward(),
        Err(error) => {
            // Neither the window, which may not run outside the unit, nor the forwarder,
            // which from inside it would wait on its own activation.
            tracing::error!(%error, "cannot read /proc/self/cgroup");
            return ExitCode::FAILURE;
        }
    }
    let Some(dirs) = Dirs::from_vars("athanor-settings", |name| env::var_os(name)) else {
        tracing::error!("no absolute XDG_RUNTIME_DIR, or no absolute HOME to place the cache");
        return ExitCode::FAILURE;
    };
    // SE6: before any thread. Grants the runtime state and dconf flag, fontconfig's cache, and
    // the SE6 user configuration/data directories, created first when missing
    // (`doc_settings.md:65-73`).
    let mut write = dirs::private_dirs(&dirs.runtime, &["athanor-settings", "dconf"]);
    let mut se6 = se6_write_dirs(&dirs, data_home(|name| env::var_os(name)).as_deref());
    create_se6_dirs(&se6);
    match Store::from_env().and_then(|store| store.dir_for_confinement()) {
        Ok(store_dir) => se6.push(store_dir),
        Err(err) => tracing::warn!(
            error = %err,
            "cannot resolve sulphur preference store directory for confinement",
        ),
    }
    let mut existing_dirs: Vec<&Path> = Vec::with_capacity(se6.len().saturating_add(1));
    existing_dirs.push(dirs.cache.as_path());
    existing_dirs.extend(se6.iter().map(PathBuf::as_path));
    write.extend(dirs::existing(&existing_dirs, dirs::owned_dir));
    let replace = keyboard_grant(keyboard::dir());
    let confined = sandbox::ensure_single_threaded()
        .and_then(|()| sandbox::restrict_writes_and_replace(&write, &[], &replace))
        .and_then(|()| sandbox::deny_tcp());
    if let Err(err) = confined {
        tracing::error!(error = %err, "cannot confine Settings with Landlock; refusing to run unconfined");
        return ExitCode::FAILURE;
    }
    // After single-thread confinement: start the Tokio runtime for `athanor-services` models.
    match Runtime::start() {
        Ok(runtime) => athanor_controls::bridge::install(
            runtime.handle().clone(),
            PathBuf::from(BACKLIGHT_ROOT),
            ClientIdentity {
                name: "athanor-settings",
                id: window::APP_ID,
            },
        ),
        Err(err) => tracing::error!(error = %err, "cannot start the runtime of the models"),
    }
    i18n::init();
    let registry = Registry::new();
    let state_dir = dirs.unit_runtime.clone();
    // A run that ended with its window open reopens it (SE5).
    let reopen = window_state::reopen(&registry, &state_dir).unwrap_or_else(|error| {
        tracing::warn!(%error, "cannot read the window state; nothing is reopened");
        None
    });

    let shows: Rc<RefCell<VecDeque<window::Show>>> = Rc::default();
    // Held for the life of the process: dropping it releases the name.
    let _owner = bus::own(shows.clone(), || {
        if let Err(err) = athanor_unit::notify::notify_ready() {
            tracing::warn!(error = %err, "cannot tell systemd Settings is ready");
        }
    });
    let first = match reopen {
        // A page a later build no longer draws opens the landing page, as a Show of it would.
        Some(target) => First::Reopen(window::resolve(&registry, &target.to_string())),
        None => loop {
            if let Some((target, token)) = window::take_show(&registry, &shows) {
                break First::Show(target, token);
            }
            glib::MainContext::default().iteration(true);
        },
    };

    let glib = match GlibSource::new() {
        Ok(glib) => glib,
        Err(error) => {
            tracing::error!(%error, "cannot run GLib's main context");
            return ExitCode::FAILURE;
        }
    };
    let info = Rc::default();
    info::fetch(&info);
    let settings = Settings::new(
        registry,
        look::look(&Appearance::read()),
        i18n::is_rtl(),
        first,
        info,
        shows,
        Some(state_dir),
    )
    .with_services(athanor_controls::bridge::services());
    // Resident (SE5): the run outlives the window, which the next `Show` builds again in this
    // process, and ends with the unit.
    match driver::run_with(settings, glib) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "Settings stopped");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use athanor_settings_core::target::Target;

    /// A new runtime directory named as systemd names Settings' own, holding a saved state and
    /// the marker of a reopened page: `(the directory RUNTIME_DIRECTORY names, its parent)`.
    fn saved(name: &str) -> (String, PathBuf) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after 1970")
            .as_nanos();
        let parent = env::temp_dir().join(format!(
            "athanor-settings-{name}-{}-{nanos}",
            std::process::id()
        ));
        let dir = parent.join("athanor-settings");
        fs::create_dir_all(&dir).expect("create the test directory");
        window_state::save(&dir, Target::Landing).expect("save the state");
        window_state::mark(&dir).expect("mark the reopen");
        (dir.to_string_lossy().into_owned(), parent)
    }

    fn kept(dir: &str) -> bool {
        let dir = PathBuf::from(dir);
        dir.join(window_state::FILE).exists() && dir.join(window_state::MARKER).exists()
    }

    /// `ExitCode` has no equality; its debug text names the status.
    fn exits_zero(code: ExitCode) -> bool {
        format!("{code:?}") == format!("{:?}", ExitCode::SUCCESS)
    }

    #[test]
    fn a_successful_stop_clears_the_state_and_a_failed_one_keeps_it() {
        let (dir, parent) = saved("stop-success");
        assert!(exits_zero(stopped(Some("success"), Some(&dir))));
        assert!(!PathBuf::from(&dir).join(window_state::FILE).exists());
        assert!(!PathBuf::from(&dir).join(window_state::MARKER).exists());
        fs::remove_dir_all(parent).expect("remove the test directory");

        for result in [Some("exit-code"), Some("signal"), Some("timeout"), Some(""), None] {
            let (dir, parent) = saved("stop-failed");
            assert!(exits_zero(stopped(result, Some(&dir))));
            assert!(kept(&dir), "{result:?} keeps the state");
            fs::remove_dir_all(parent).expect("remove the test directory");
        }
    }

    #[test]
    fn a_failed_clear_still_exits_zero() {
        // `state` a directory: removing it as a file fails, and the clear returns the error.
        let (dir, parent) = saved("stop-clear-fails");
        let state = PathBuf::from(&dir).join(window_state::FILE);
        fs::remove_file(&state).expect("remove the state file");
        fs::create_dir(&state).expect("create a directory in its place");
        assert!(window_state::clear(&PathBuf::from(&dir)).is_err());
        assert!(exits_zero(stopped(Some("success"), Some(&dir))));
        // No directory of Settings among the names, or none at all.
        assert!(exits_zero(stopped(Some("success"), Some("/run/user/1000/other"))));
        assert!(exits_zero(stopped(Some("success"), None)));
        fs::remove_dir_all(parent).expect("remove the test directory");
    }

    #[test]
    fn only_the_unit_cgroup_runs_the_window() {
        let unit =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/athanor-settings.service\n";
        assert!(in_unit(unit));
        let bar = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-athanor-os.athanor.Settings-4242.scope\n";
        assert!(!in_unit(bar));
        assert!(!in_unit("0::/user.slice/athanor-settings.service/sub\n"));
        assert!(!in_unit("1:name=systemd:/athanor-settings.service\n"));
        assert!(!in_unit(""));
    }

    #[test]
    fn an_argument_that_is_not_utf8_is_a_usage_error() {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(b"--show=\xff".to_vec());
        assert_eq!(show_target([bad]), Err("--show=\u{fffd}".to_owned()));
        assert_eq!(
            show_target([OsString::from("--show=about")]),
            Ok("about".to_owned())
        );
        assert_eq!(show_target([]), Ok(String::new()));
    }

    #[test]
    fn se6_write_dirs_names_the_user_directories() {
        let dirs = Dirs::from_vars("athanor-settings", |name| match name {
            "HOME" => Some(OsString::from("/home/ada")),
            "XDG_RUNTIME_DIR" => Some(OsString::from("/run/user/1000")),
            _ => None,
        })
        .expect("dirs");
        let data = data_home(|name| match name {
            "HOME" => Some(OsString::from("/home/ada")),
            _ => None,
        });
        assert_eq!(data.as_deref(), Some(Path::new("/home/ada/.local/share")));
        assert_eq!(
            se6_write_dirs(&dirs, data.as_deref()),
            vec![
                PathBuf::from("/home/ada/.config/athanor"),
                PathBuf::from("/home/ada/.local/share/backgrounds"),
            ]
        );
    }

    #[test]
    fn se6_write_dirs_are_created_and_granted_for_a_fresh_home() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after 1970")
            .as_nanos();
        let home = env::temp_dir().join(format!(
            "athanor-settings-fresh-home-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir(&home).expect("create the test home");
        let vars = |name: &str| match name {
            "HOME" => Some(home.clone().into_os_string()),
            "XDG_RUNTIME_DIR" => Some(OsString::from("/run/user/1000")),
            _ => None,
        };
        let dirs = Dirs::from_vars("athanor-settings", vars).expect("dirs");
        let se6 = se6_write_dirs(&dirs, data_home(vars).as_deref());
        assert!(se6.iter().all(|dir| !dir.exists()), "the home lacks them");
        let paths: Vec<&Path> = se6.iter().map(PathBuf::as_path).collect();
        assert!(dirs::existing(&paths, dirs::owned_dir).is_empty());

        create_se6_dirs(&se6);
        assert!(se6.iter().all(|dir| dir.is_dir()), "created: {se6:?}");
        assert_eq!(dirs::existing(&paths, dirs::owned_dir).len(), se6.len());
        fs::remove_dir_all(&home).expect("remove the test home");

        // A file where `.config` belongs: the directory beneath it cannot be created, and it
        // is left ungranted, with no parent granted in its place.
        fs::create_dir(&home).expect("create the test home");
        fs::write(home.join(".config"), "").expect("a file in place of .config");
        let blocked = vec![dirs.config.join("athanor")];
        create_se6_dirs(&blocked);
        let blocked_paths: Vec<&Path> = blocked.iter().map(PathBuf::as_path).collect();
        assert!(dirs::existing(&blocked_paths, dirs::owned_dir).is_empty());
        fs::remove_dir_all(&home).expect("remove the test home");
    }

    #[test]
    fn the_keyboard_directory_is_granted_only_when_it_exists_and_never_created() {
        let home = env::temp_dir().join(format!(
            "athanor-settings-keyboard-grant-{}",
            std::process::id()
        ));
        let _stale = fs::remove_dir_all(&home);
        let dir = home.join("component").join("v1");
        assert!(keyboard_grant(None).is_empty(), "no configuration home");
        assert!(keyboard_grant(Some(dir.clone())).is_empty(), "missing");
        assert!(!home.exists(), "neither it nor a parent is created");

        fs::create_dir_all(&dir).expect("the directory");
        assert_eq!(keyboard_grant(Some(dir.clone())).len(), 1, "granted once it exists");

        // A link in its place is refused, not followed to what it names.
        fs::remove_dir(&dir).expect("remove the directory");
        std::os::unix::fs::symlink(&home, &dir).expect("a link");
        assert!(keyboard_grant(Some(dir)).is_empty(), "a link is not granted");
        fs::remove_dir_all(&home).expect("remove the test home");
    }

    /// SE6's grant against the client's own writer, with Landlock as `main` applies it: a layout
    /// write replaces `xkb_config`; no file is written beside its directory or in the component
    /// above it, and no directory is made there or in it. The writer reads `XDG_CONFIG_HOME`, so
    /// the confined part runs in a process of its own that is given one, and no test here changes
    /// the environment the others read.
    #[test]
    fn a_confined_layout_write_succeeds_and_no_directory_or_file_beside_it() {
        let home = env::temp_dir().join(format!(
            "athanor-settings-confined-keyboard-{}",
            std::process::id()
        ));
        let _stale = fs::remove_dir_all(&home);
        let output = std::process::Command::new(env::current_exe().expect("test binary"))
            .args(["--exact", "tests::confined_keyboard_child", "--ignored"])
            .args(["--nocapture", "--test-threads", "1"])
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env(CONFINED_CHILD, "1")
            .output()
            .expect("the confined child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::remove_dir_all(&home).expect("remove the test home");
    }

    /// Set for the process `a_confined_layout_write_succeeds_and_no_directory_or_file_beside_it`
    /// starts.
    const CONFINED_CHILD: &str = "ATHANOR_SETTINGS_CONFINED_CHILD";

    /// The confined part of the test above, in the process it starts.
    #[test]
    #[ignore = "run by a_confined_layout_write_succeeds_and_no_directory_or_file_beside_it"]
    fn confined_keyboard_child() {
        use athanor_sulphur_client::keyboard::{Layout, XkbLayouts};

        if env::var_os(CONFINED_CHILD).is_none() {
            return;
        }
        let config = PathBuf::from(env::var_os("XDG_CONFIG_HOME").expect("set by the parent"));
        let dir = keyboard::dir().expect("a configuration home");
        assert!(dir.starts_with(config.join("cosmic")), "{dir:?}");
        fs::create_dir_all(&dir).expect("the keyboard directory");
        let component = dir.parent().expect("the component").to_owned();
        let cosmic = config.join("cosmic");
        std::thread::spawn(move || {
            let replace = keyboard_grant(keyboard::dir());
            assert_eq!(replace.len(), 1, "the directory is granted");
            sandbox::restrict_writes_and_replace(&[], &[], &replace)
                .expect("Landlock must be enforced, not skipped");
            let layouts = |names: &[&str]| XkbLayouts {
                layouts: names
                    .iter()
                    .map(|name| Layout {
                        layout: (*name).to_owned(),
                        variant: String::new(),
                    })
                    .collect(),
                ..XkbLayouts::default()
            };
            keyboard::write(&layouts(&["us"])).expect("the first write creates the record");
            keyboard::write(&layouts(&["us", "de"])).expect("the next replaces it");
            assert_eq!(
                keyboard::read().expect("read").layouts,
                layouts(&["us", "de"]).layouts
            );
            let denied = |result: io::Result<()>, what: &str| {
                assert_eq!(
                    result.expect_err(what).kind(),
                    io::ErrorKind::PermissionDenied,
                    "{what}"
                );
            };
            denied(fs::write(cosmic.join("file"), b"x"), "a file beside the component");
            denied(fs::write(component.join("file"), b"x"), "a file in the component");
            denied(fs::create_dir(component.join("v2")), "a directory beside the granted one");
            denied(fs::create_dir(dir.join("sub")), "a directory in the granted one");
        })
        .join()
        .expect("the confined thread");
    }
}
