//! The fonts the lock draws with are the system's (doc_lock_and_prompts.md, LP14): once
//! `system_files::alone` ran, no font folder of the home is opened, and no variable names the home.
//! The environment is the process's: this binary has one test, which sets it before anything reads
//! it.

use std::path::Path;
use std::{env, fs, process};

use athanor_lock::account::Account;
use athanor_lock::card::Face;
use athanor_lock::{look, system_files};
use athanor_sal::{render, Kind, Ui};
use athanor_style::variant::Variant;
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify};

/// The environment names `home` everywhere a library looks for a user's fonts.
fn name(home: &Path) {
    env::set_var("HOME", home);
    env::set_var("XDG_CONFIG_HOME", home.join(".config"));
    env::set_var("XDG_DATA_HOME", home.join(".local/share"));
    env::set_var("XDG_CACHE_HOME", home.join(".cache"));
}

/// Draws a text; whether it left any ink.
fn draw() -> bool {
    Face::new(Variant::Light, Account::of_this_user());
    let mut ui = Ui::new("t", look::theme(Variant::Light), false);
    ui.add(Ui::ROOT, Kind::Label("Locked".to_owned()));
    let pixmap = render(&mut ui, 1.0).expect("Sal draws");
    let (pixels, _) = pixmap.data_as_u8_slice().as_chunks::<4>();
    pixels.iter().any(|pixel| Some(pixel) != pixels.first())
}

#[test]
fn the_fonts_are_the_systems_alone() {
    let home = env::temp_dir().join(format!("athanor-lock-system-files-{}", process::id()));
    let opened = Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC).expect("inotify");
    for folder in [".fonts", ".local/share/fonts", ".config/fontconfig/conf.d"] {
        let folder = home.join(folder);
        fs::create_dir_all(&folder).expect("the folder");
        opened
            .add_watch(&folder, AddWatchFlags::IN_OPEN)
            .expect("the watch");
    }
    let opened = || opened.read_events().map_or(0, |events| events.len());

    name(&home);
    for variable in [
        "FONTCONFIG_FILE",
        "FONTCONFIG_PATH",
        "FONTCONFIG_SYSROOT",
        "XCOMPOSEFILE",
        "XLOCALEDIR",
        "XKB_CONFIG_ROOT",
        "XKB_CONFIG_EXTRA_PATH",
        "XKB_CONFIG_VERSIONED_EXTENSIONS_PATH",
        "XKB_CONFIG_UNVERSIONED_EXTENSIONS_PATH",
        "LOCPATH",
        "GCONV_PATH",
        "TZDIR",
        "TZ",
        "XDG_CONFIG_DIRS",
        "XDG_DATA_DIRS",
    ] {
        env::set_var(variable, home.join("named"));
    }
    system_files::alone();
    let of_the_home: Vec<_> = env::vars_os()
        .filter(|(_, value)| Path::new(value).starts_with(&home))
        .collect();
    let drawn = draw();
    let alone = opened();

    // The watches do see the home's folders opened, when the environment names them.
    name(&home);
    draw();
    let seen = opened();
    fs::remove_dir_all(&home).expect("the home removed");

    // A time zone by its name stays; one that leaves the zones' folder goes.
    for (zone, kept) in [
        ("Europe/Rome", true),
        ("<+0330>-3:30", true),
        (":Europe/../../named", false),
        ("../named", false),
    ] {
        env::set_var("TZ", zone);
        system_files::alone();
        assert_eq!(env::var_os("TZ").is_some(), kept, "{zone}");
    }
    assert_eq!(of_the_home, []);
    assert!(drawn, "the text left no ink");
    assert_eq!(alone, 0, "folders of the home opened");
    assert!(seen > 0, "the watches see nothing");
}
