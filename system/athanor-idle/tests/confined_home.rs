//! What the daemon's confinement (SD17) grants of the user's home: the two directories it reads,
//! on the home's own disk, to read files and list directories alone. The mounts are real ones, in
//! namespaces of the test's own (`alone`).

#[path = "../../athanor-style/tests/common/alone.rs"]
mod alone;

use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, LazyLock};
use std::time::Duration;
use std::{env, fs, thread};

use alone::{alone, mount, unmount};
use athanor_idle::confine;
use athanor_style::home::Home;
use athanor_sulphur_client::idle::CONFIG_DIR;

/// How long the confinement and what follows it may take.
const WAIT: Duration = Duration::from_secs(30);

const DATABASE: &str = "dconf/user";
/// A key of the Power page's store.
static KEY: LazyLock<[&str; 1]> = LazyLock::new(|| [format!("{CONFIG_DIR}/a_key").leak()]);
/// Files beside the ones the daemon reads, which it is never granted: in `~/.config`, in the
/// directory of the store's component and beside that one.
static BESIDE: LazyLock<[&str; 3]> = LazyLock::new(|| {
    let (component, _) = CONFIG_DIR.rsplit_once('/').expect("a version");
    let component = format!("{component}/file").leak();
    ["beside/file", "cosmic/beside/file", component]
});

/// A home with a file at each of `files` beneath `~/.config`, and a runtime directory.
fn base(name: &str, files: &[&str]) -> PathBuf {
    let base = env::temp_dir().join(format!("athanor-idle-{name}-{}", std::process::id()));
    fs::create_dir_all(base.join("home/.config")).expect("the home");
    let mut private = fs::DirBuilder::new();
    private
        .mode(0o700)
        .create(base.join("runtime"))
        .expect("the runtime directory");
    for file in files {
        write(&base, file);
    }
    base
}

fn write(base: &Path, file: &str) {
    let file = base.join("home/.config").join(file);
    fs::create_dir_all(file.parent().expect("a directory")).expect("the directory");
    fs::write(file, "x").expect("the file");
}

/// What `work` returns on a thread confined as the daemon is at its start, within [`WAIT`].
fn confined<T: Send + 'static>(base: &Path, work: impl FnOnce() -> T + Send + 'static) -> T {
    let base = base.to_owned();
    let (tell, told) = mpsc::channel();
    thread::spawn(move || {
        let home = Home::at(&base.join("home"), Path::new(".config"));
        let (_, grants) = confine::daemon(&base.join("runtime"), &home).expect("the grants");
        grants.apply().expect("the confinement");
        tell.send(work())
    });
    told.recv_timeout(WAIT).expect("the confinement")
}

/// Whether the file at each of `files` beneath `~/.config` is read.
fn read(base: &Path, files: &[&str]) -> Vec<bool> {
    let config = base.join("home/.config");
    let read = |file: &&str| match fs::read(config.join(file)) {
        Ok(_) => true,
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{file}");
            false
        }
    };
    files.iter().map(read).collect()
}

#[test]
fn a_file_system_mounted_in_the_home_is_not_granted_nor_is_its_parent() {
    if !alone("a_file_system_mounted_in_the_home_is_not_granted_nor_is_its_parent") {
        return;
    }
    let base = base("mounted", &[&[DATABASE], &KEY[..], &BESIDE[..]].concat());
    // At each directory, what is still read and, of the files not beneath it, what is not.
    let store = Path::new(CONFIG_DIR);
    for (dir, still, never) in [
        (Path::new("dconf"), &KEY[..], &BESIDE[..]),
        (store, &[DATABASE], &BESIDE[..]),
        (
            store.parent().expect("its parent"),
            &[DATABASE],
            &BESIDE[..2],
        ),
        (Path::new("cosmic"), &[DATABASE], &BESIDE[..1]),
        (Path::new(""), &[], &[]),
    ] {
        let at = base.join("home/.config").join(dir);
        mount(&at);
        fs::write(at.join("mounted"), "x").expect("a file of the one mounted");
        let (still, never, mounted) = confined(&base, {
            let base = base.clone();
            let mounted = dir.join("mounted").display().to_string();
            move || {
                let mounted = read(&base, &[&mounted]);
                (read(&base, still), read(&base, never), mounted)
            }
        });
        assert!(still.iter().all(|read| *read), "{dir:?}: what is read");
        assert!(!never.contains(&true), "{dir:?}: what is not");
        assert_eq!(mounted, [false], "{dir:?}: what is mounted");
        unmount(&at);
    }
    fs::remove_dir_all(&base).expect("the directory removed");
}

#[test]
fn the_home_is_granted_for_the_settings_alone_and_to_be_read() {
    let base = base("granted", &[&[DATABASE], &KEY[..], &BESIDE[..]].concat());
    let schemas = "../.local/share/glib-2.0/schemas/gschemas.compiled";
    write(&base, schemas);
    let program = base.join("home/.config/dconf/program");
    fs::copy("/usr/bin/true", &program).expect("a program");
    fs::set_permissions(&program, PermissionsExt::from_mode(0o700)).expect("executable");
    confined(&base, {
        let base = base.clone();
        move || {
            assert_eq!(read(&base, &[DATABASE, KEY[0]]), [true, true]);
            assert_eq!(read(&base, &BESIDE[..]), [false; 3]);
            assert_eq!(read(&base, &[schemas]), [false], "the schemas of the home");
            let error = Command::new(program)
                .status()
                .expect_err("a program of the home");
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            let error = fs::write(base.join("home/.config/dconf/new"), "x");
            let error = error.expect_err("a write in the home");
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        }
    });
    fs::remove_dir_all(&base).expect("the directory removed");
}

/// The store made after the start is read, whichever of its directories exists before.
#[test]
fn a_store_made_later_is_read() {
    for (name, before) in [("cosmic", BESIDE[1]), ("component", BESIDE[2])] {
        let base = base(name, &[DATABASE, before]);
        let (tell, told) = mpsc::channel();
        let (made, wait) = mpsc::channel();
        let reading = thread::spawn({
            let base = base.clone();
            move || {
                confined(&base.clone(), move || {
                    tell.send(()).expect("the test");
                    wait.recv_timeout(WAIT).expect("the store");
                    read(&base, &[KEY[0], BESIDE[0]])
                })
            }
        });
        told.recv_timeout(WAIT).expect("the confinement");
        write(&base, BESIDE[0]);
        write(&base, KEY[0]);
        made.send(()).expect("the reader");
        assert_eq!(reading.join().expect("the reader"), [true, false], "{name}");
        fs::remove_dir_all(&base).expect("the directory removed");
    }
}
