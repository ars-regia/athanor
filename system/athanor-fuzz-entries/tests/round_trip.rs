//! The files Settings writes through athanor-sulphur-client, read back by the compositor's own
//! readers (issue #2070): `xkb_config` and `accessibility_zoom` of the cosmic directory, and the
//! store families `bindings.toml`, `input.toml` and `windows.toml`. Each is written with the
//! client's writer and must be taken whole by athanor-sulphur's reader, with the values written
//! and no warning, so that either side changing alone fails here.
//!
//! The writer and the reader of each file are separate code until one schema crate serves both;
//! this test goes when that crate, the preference store's of issue #2072 (ADR-0150), exists.
#![cfg(all(feature = "shell", feature = "sulphur"))]

use std::path::{Path, PathBuf};

use athanor_sulphur::readers;
use athanor_sulphur_client::input::{self, Section};
use athanor_sulphur_client::keyboard::{self, Layout, XkbLayouts};
use athanor_sulphur_client::magnifier::{self, Magnifier, Movement};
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

/// The cosmic files: the one test that sets the configuration directories, which both the
/// client's writers and nothing else of this binary read.
#[test]
fn cosmic_files_round_trip() {
    let root = scratch("cosmic");
    std::env::set_var("XDG_CONFIG_HOME", root.join("config"));
    std::env::set_var("XDG_CONFIG_DIRS", root.join("system"));
    // The compositor's component, where the magnifier writes as well.
    let component = keyboard::dir().expect("XDG_CONFIG_HOME is set");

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
    keyboard::write(&layouts).expect("the client writes xkb_config");
    let read_back = readers::xkb_config(&read(&component.join("xkb_config")))
        .expect("the compositor takes the client's xkb_config");
    for written in ["us,it", "intl", "grp:alt_shift_toggle", "400", "30"] {
        assert!(read_back.contains(written), "{written} not in {read_back}");
    }

    let zoom = Magnifier {
        increment: 50,
        movement: Movement::Centered,
        show_overlay: false,
    };
    magnifier::write(&zoom).expect("the client writes accessibility_zoom");
    let read_back = readers::accessibility_zoom(&read(&component.join("accessibility_zoom")))
        .expect("the compositor takes the client's accessibility_zoom");
    // The compositor reads no overlay switch: the increment and the movement are its fields.
    for written in ["50", "Centered"] {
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
