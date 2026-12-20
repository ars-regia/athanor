//! The files Settings writes through athanor-sulphur-client, read back by the compositor's own
//! readers (issue #2070): the preference store's families `keyboard.toml`, `accessibility.toml`,
//! `bindings.toml`, `input.toml` and `windows.toml`. Each is written with the client's writer and
//! must be taken whole by athanor-sulphur's reader, with the values written and no warning, so
//! that either side changing alone fails here.
//!
//! The writer and the reader of each file are separate code until one schema crate serves both;
//! this test goes when that crate, the preference store's of issue #2072 (ADR-0150), exists.
#![cfg(all(feature = "shell", feature = "sulphur"))]

use std::path::{Path, PathBuf};

use athanor_sulphur::readers;
use athanor_sulphur_client::accessibility::{self, Magnifier, Movement};
use athanor_sulphur_client::input::{self, Section};
use athanor_sulphur_client::keyboard::{self, Layout, XkbLayouts};
use athanor_sulphur_client::store::Store;
use athanor_sulphur_client::{shortcuts, window_management};
use toml::{Table, Value};

/// A directory of the test's own, emptied first.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("round-trip-{name}-{}", std::process::id()));
    let _stale = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// The families whose writers find the store through the environment: the one test that sets
/// the configuration directories, which both the client's writers and nothing else of this
/// binary read.
#[test]
fn keyboard_and_magnifier_round_trip() {
    let root = scratch("environment");
    std::env::set_var("XDG_CONFIG_HOME", root.join("config"));
    std::env::set_var("XDG_CONFIG_DIRS", root.join("system"));
    // The client names the store's directories, so this test does not.
    let store = Store::from_env()
        .and_then(|store| store.dir_for_confinement())
        .expect("the store's directory");
    let keyboard_dir = keyboard::store()
        .and_then(|store| store.dir_for_confinement())
        .expect("the keyboard's directory");

    let layouts = XkbLayouts {
        layouts: vec![
            Layout {
                layout: "us".into(),
                variant: "intl".into(),
            },
            Layout {
                layout: "it".into(),
                variant: String::new(),
            },
        ],
        options: "grp:alt_shift_toggle".into(),
        repeat_delay: 400,
        repeat_rate: 30,
    };
    keyboard::write(&layouts).expect("the client writes keyboard.toml");
    let file = keyboard_dir.join(keyboard::FILE);
    let (read_back, warnings) =
        readers::keyboard(&read(&file)).expect("the compositor takes the client's keyboard.toml");
    assert_eq!(warnings, Vec::<String>::new());
    for written in ["us,it", "intl", "grp:alt_shift_toggle", "400", "30"] {
        assert!(read_back.contains(written), "{written} not in {read_back}");
    }

    // Each field away from the compositor's default, so that a field it skips shows.
    let zoom = Magnifier {
        increment: 75,
        movement: Movement::Centered,
        mouse_shortcuts: false,
    };
    accessibility::write(&zoom).expect("the client writes accessibility.toml");
    let (read_back, warnings) = readers::accessibility(&read(&store.join(accessibility::FILE)))
        .expect("the compositor takes the client's accessibility.toml");
    assert_eq!(warnings, Vec::<String>::new());
    for written in ["increment: 75", "moves: Centered", "mouse_shortcuts: false"] {
        assert!(read_back.contains(written), "{written} not in {read_back}");
    }
}

#[test]
fn store_families_round_trip() {
    let dir = scratch("store");
    let store = Store::at(dir.clone());

    let mut binding = Table::new();
    binding.insert("keys".into(), Value::String("Super+t".into()));
    binding.insert("action".into(), Value::String("spawn".into()));
    binding.insert(
        "command".into(),
        Value::String("foot --title round-trip".into()),
    );
    shortcuts::bind(&store, &binding).expect("the client writes bindings.toml");
    shortcuts::set_command(&store, "terminal", Some("my-terminal")).expect("a system command");
    let (bindings, warnings) = readers::bindings(&read(&dir.join(shortcuts::FILE)))
        .expect("the compositor takes the client's bindings.toml");
    assert_eq!(warnings, Vec::<String>::new());
    for written in ["round-trip", "my-terminal"] {
        assert!(bindings.contains(written), "{written} not in {bindings}");
    }

    input::set(
        &store,
        Section::Mouse,
        "left_handed",
        Some(Value::Boolean(true)),
    )
    .expect("mouse");
    input::set(
        &store,
        Section::Touchpad,
        "tap_to_click",
        Some(Value::Boolean(false)),
    )
    .expect("touchpad");
    input::set(
        &store,
        Section::Mouse,
        "scroll_factor",
        Some(Value::Float(2.5)),
    )
    .expect("scroll");
    let (settings, warnings) = readers::input(&read(&dir.join(input::FILE)))
        .expect("the compositor takes the client's input.toml");
    assert_eq!(warnings, Vec::<String>::new());
    assert!(settings.contains("2.5"), "{settings}");

    window_management::set(&store, "active_hint", Some(Value::Boolean(false))).expect("windows");
    let (windows, warnings) = readers::windows(&read(&dir.join(window_management::FILE)))
        .expect("the compositor takes the client's windows.toml");
    assert_eq!(warnings, Vec::<String>::new());
    assert!(windows.contains("active_hint: false"), "{windows}");
}
