//! The user's settings read only on the disk the home is on (`athanor_style::home`): a file system
//! mounted in the home is not entered, and one the home itself is on is read only when its type is
//! a disk's. The mounts are real ones, in namespaces of the test's own, and touch nothing of the
//! machine.

#[path = "common/alone.rs"]
mod alone;
mod common;

use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::{env, fs, thread};

use alone::{alone, mount, unmount};
use athanor_style::dconf::{set_system_root, Changes, Store, Value};
use athanor_style::home::Home;
use athanor_style::reader::Keys;

const KEYS: [(&str, &str); 1] = [("org.example.home", "scale")];

/// A new directory with the files of a system, whose database sets the scale to 1.5, and a home
/// `home`, whose user set it to 2.
fn system(name: &str) -> PathBuf {
    let root = common::scratch(name);
    let schema = root.join("org.example.home.gschema.xml");
    let xml = r#"<schemalist><schema id="org.example.home" path="/org/example/home/">
        <key name="scale" type="d"><default>1.0</default></key></schema></schemalist>"#;
    fs::write(&schema, xml).expect("the schema");
    common::compile_schemas(&root.join("usr/share/glib-2.0/schemas"), &[schema]);
    for dir in ["etc/dconf/profile", "etc/dconf/db", "home/.config/dconf"] {
        fs::create_dir_all(root.join(dir)).expect("a directory");
    }
    let profile = root.join("etc/dconf/profile/user");
    fs::write(profile, "user-db:user\nsystem-db:site\n").expect("the profile");
    set_scale(&root.join("etc/dconf/db/site"), "1.5");
    set_scale(&root.join("home/.config/dconf/user"), "2.0");
    root
}

/// Makes `database`, with its directory, hold `scale`.
fn set_scale(database: &Path, scale: &str) {
    fs::create_dir_all(database.with_file_name("")).expect("the database's directory");
    common::compile_database(
        database,
        &format!("[org/example/home]\nscale={scale}\n"),
        &[],
    );
}

/// The home `home` of the environment, opened now.
fn home(home: &Path) -> Arc<Home> {
    env::set_var("HOME", home);
    for name in ["XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "DCONF_PROFILE"] {
        env::remove_var(name);
    }
    Arc::new(Home::open())
}

/// Whether the user's database was read, or is not there, and the scale.
fn read(home: &Arc<Home>) -> (bool, Option<Value>) {
    let store = Store::beneath(Arc::clone(home));
    let Keys { complete, mut keys } = Keys::read(&store, &KEYS);
    (complete, keys.remove(0).map(|key| key.value))
}

const USERS: (bool, Option<Value>) = (true, Some(Value::Number(2.0)));
const SYSTEMS: (bool, Option<Value>) = (false, Some(Value::Number(1.5)));

#[test]
fn a_file_system_mounted_in_the_home_is_not_entered() {
    if !alone("a_file_system_mounted_in_the_home_is_not_entered") {
        return;
    }
    let root = system("home-mounts");
    set_system_root(root.clone()).expect("one root");
    let at = root.join("home");
    let held = home(&at);
    assert_eq!(read(&held), USERS);

    // In the home, at each directory on the way, whether the home was opened before or after.
    let database = at.join(".config/dconf/user");
    for dir in [".config/dconf", ".config"] {
        mount(&at.join(dir));
        set_scale(&database, "3.0");
        for held in [&held, &home(&at)] {
            assert_eq!(read(held), SYSTEMS, "{dir}");
            Changes::beneath(Arc::clone(held), "dconf".into()).expect("a watch");
        }
        unmount(&at.join(dir));
        assert_eq!(read(&held), USERS, "{dir}: unmounted");
    }

    // Over the home: the one opened before is the one beneath.
    mount(&at);
    set_scale(&database, "3.0");
    assert_eq!(read(&held), USERS, "opened before");
    let mounted = (true, Some(Value::Number(3.0)));
    assert_eq!(read(&home(&at)), mounted, "opened after");
    unmount(&at);
    fs::remove_dir_all(&root).expect("the directory removed");
}

#[test]
fn a_home_on_a_file_system_of_another_type_is_not_read() {
    for home in ["/proc", "/proc/sys"] {
        let home = Home::at(Path::new(home), Path::new(".config"));
        let error = home.folder().expect_err("not a disk's");
        assert_eq!(error.kind(), ErrorKind::Unsupported);
    }
}

/// `~/.config` may be a link to another folder of the home, relative or absolute, by either name
/// of the home; one that is missing, or a home that is, holds nothing.
#[test]
fn a_linked_configuration_directory_is_followed_in_the_home() {
    // The environment is the process's: a run of its own, as for the mounts.
    if !alone("a_linked_configuration_directory_is_followed_in_the_home") {
        return;
    }
    let root = system("home-links");
    set_system_root(root.clone()).expect("one root");
    let at = root.join("home");
    let config = at.join(".config");
    let nothing = (true, Some(Value::Number(1.5)));
    assert_eq!(read(&home(&root.join("missing"))), nothing, "no home");
    fs::create_dir(at.join("files")).expect("a folder");
    fs::rename(&config, at.join("files/config")).expect("the directory moved");
    assert_eq!(read(&home(&at)), nothing, "no ~/.config");
    symlink(&at, root.join("name")).expect("another name of the home");
    // Beneath a mount of its own, as `/var/home` is: an absolute link starts on another one.
    bind(&at);
    for target in [PathBuf::from("files/config"), at.join("files/config")] {
        symlink(&target, &config).expect("the link");
        assert_eq!(read(&home(&at)), USERS, "{target:?}");
        assert_eq!(read(&home(&root.join("name"))), USERS, "{target:?}");
        fs::remove_file(&config).expect("the link removed");
    }
    // Out of the home.
    symlink(root.join("etc"), &config).expect("the link");
    assert!(!read(&home(&at)).0, "a link out of the home");
    unmount(&at);
    // Out of the home too, by its name and then `..`, to a folder on its own disk.
    fs::rename(at.join("files/config"), root.join("beside")).expect("the directory moved");
    bind(&root);
    fs::remove_file(&config).expect("the link removed");
    symlink(at.join("../beside"), &config).expect("the link");
    assert!(!read(&home(&at)).0, "a link out of the home by `..`");
    unmount(&root);
    // A link to itself, and one to the home itself, where the directory is then.
    fs::remove_file(&config).expect("the link removed");
    symlink(&config, &config).expect("the link");
    assert!(!read(&home(&at)).0, "a link to itself");
    fs::remove_file(&config).expect("the link removed");
    symlink(&at, &config).expect("the link");
    fs::rename(root.join("beside/dconf"), at.join("dconf")).expect("the directory moved");
    assert_eq!(read(&home(&at)), USERS, "the home itself");
    fs::remove_file(&config).expect("the link removed");
    fs::create_dir(&config).expect("~/.config");
    // The directory itself a link, in the home and then out of it, all on one disk.
    let dir = config.join("dconf");
    symlink("../dconf", &dir).expect("the link");
    assert_eq!(read(&home(&at)), USERS, "a link in the home");
    fs::rename(at.join("dconf"), root.join("beside/dconf")).expect("the directory moved");
    for target in [Path::new("../../beside/dconf"), &root.join("beside/dconf")] {
        fs::remove_file(&dir).expect("the link removed");
        symlink(target, &dir).expect("the link");
        assert!(dir.join("user").exists());
        assert!(!read(&home(&at)).0, "{target:?}");
    }
    fs::remove_dir_all(&root).expect("the directory removed");
}

/// Mounts `dir` on itself.
fn bind(dir: &Path) {
    let done = Command::new("mount")
        .arg("--bind")
        .args([dir, dir])
        .status();
    assert!(done.expect("mount on PATH").success(), "{dir:?}");
}

/// A mount made while the home is opened is known: the home is read all the same.
#[test]
fn a_home_mounted_while_it_is_opened_is_read() {
    if !alone("a_home_mounted_while_it_is_opened_is_read") {
        return;
    }
    const MOUNTS: usize = 200;
    let root = system("home-mounting");
    set_system_root(root.clone()).expect("one root");
    let at = root.join("home");
    let mounting = thread::spawn({
        let at = at.clone();
        move || (0..MOUNTS).for_each(|_| bind(&at))
    });
    while !mounting.is_finished() {
        let held = Home::at(&at, Path::new(".config"));
        held.file(Path::new("dconf/user"), true)
            .expect("the user's database");
    }
    mounting.join().expect("the mounts");
    (0..MOUNTS).for_each(|_| unmount(&at));
    fs::remove_dir_all(&root).expect("the directory removed");
}

/// A directory made after the watch, with those above it, is followed from then on, and the
/// files that change in it are named.
#[test]
fn a_directory_made_later_is_followed() {
    if !alone("a_directory_made_later_is_followed") {
        return;
    }
    let root = system("home-later");
    let held = home(&root.join("home"));
    let changes = Changes::beneath(held, "one/two/v1".into()).expect("the watch");
    assert_eq!(changes.take_names().expect("events"), None);
    let config = root.join("home/.config");
    for other in ["other", "two", "v1"] {
        fs::write(config.join(other), "").expect("a file");
    }
    assert_eq!(changes.take_names().expect("events"), None, "not its own");
    let dir = config.join("one/two/v1");
    fs::create_dir_all(&dir).expect("the directories");
    assert!(changes.take().expect("events"), "made");
    fs::write(dir.join("key"), "1").expect("the file");
    let names = changes.take_names().expect("events").expect("a change");
    assert!(names.iter().all(|name| name == "key") && !names.is_empty());
    fs::remove_dir_all(&root).expect("the directory removed");
}

/// The home of a new account has no `~/.config`: the home is watched until it is made, and no
/// longer.
#[test]
fn a_configuration_directory_made_later_is_followed() {
    if !alone("a_configuration_directory_made_later_is_followed") {
        return;
    }
    let root = common::scratch("home-new");
    for beneath in [true, false] {
        let at = root.join(format!("home-{beneath}"));
        fs::create_dir(&at).expect("the home");
        let held = home(&at);
        let changes = match beneath {
            true => Changes::beneath(held, "dconf".into()),
            false => Changes::new(),
        };
        let changes = changes.expect("the watch");
        for other in ["Documents", "dconf"] {
            fs::create_dir(at.join(other)).expect("a folder");
        }
        assert_eq!(changes.take_names().expect("events"), None, "not its own");
        fs::create_dir(at.join(".config")).expect("~/.config");
        assert!(changes.take().expect("events"), "~/.config made");
        // Made between two readings of the events: neither is the directory's.
        fs::create_dir(at.join("Music")).expect("a folder");
        fs::create_dir(at.join(".config/dconf")).expect("the directory");
        let made = changes.take_names().expect("events");
        assert_eq!(made, Some(Vec::new()), "the directory made");
        fs::write(at.join(".config/dconf/user"), "").expect("the database");
        let names = changes.take_names().expect("events").expect("a change");
        assert!(names.iter().all(|name| name == "user") && !names.is_empty());
        // `~/.config` and the directory: the home is left alone.
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", changes.as_raw_fd()));
        let watches = info.expect("the watches");
        assert_eq!(watches.matches("inotify wd:").count(), 2, "{watches}");
    }
    fs::remove_dir_all(&root).expect("the directory removed");
}
