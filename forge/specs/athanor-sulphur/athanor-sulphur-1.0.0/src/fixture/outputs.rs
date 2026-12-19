//! ADR-0159 and OS14: the output configuration kept across a restart (`output_state.rs`). A
//! configuration a client applies is written as the record of its set, which a compositor
//! started again on the same outputs applies; a corrupt file changes nothing. The parser's and
//! the checks' rules are `output_state.rs`'s unit tests.

use super::*;
use crate::output_state::{parse, Identity};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// A state file of its own for one test.
fn state_file(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sulphur-{test}-{}", std::process::id()));
    let _stale = std::fs::remove_dir_all(&dir);
    dir.join("athanor-sulphur/outputs")
}

/// A compositor that keeps its records in `file`, its outputs read as at start.
fn keeping(file: &Path) -> Running {
    let mut run = Running::start(None);
    run.state.output_management.store.path = Some(file.to_path_buf());
    run.state.restore_outputs();
    run
}

fn scale_of(run: &Running, name: &str) -> f64 {
    run.state
        .space
        .outputs()
        .find(|output| output.name() == name)
        .expect("the output")
        .current_scale()
        .fractional_scale()
}

/// The applied scale is written, 0600, and a compositor started again on the same outputs
/// applies it before any client connects.
#[test]
fn an_applied_configuration_survives_a_restart() {
    let file = state_file("restart");
    let mut run = keeping(&file);
    assert!(!file.exists(), "nothing is written before a configuration");
    let mut control_center = Local::control_center(&mut run);
    let (manager, serial) = control_center.output_manager(&mut run);
    let scaled = control_center.configure(&mut run, &manager, serial, "headless-0", |head| {
        head.set_scale(2.0)
    });
    assert_eq!(scaled, "succeeded");
    let mode = std::fs::metadata(&file)
        .expect("written")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let text = std::fs::read_to_string(&file).expect("written");
    let records = parse(&text).expect("the compositor's own file");
    let [record] = records.as_slice() else {
        panic!("one record: {records:?}");
    };
    assert_eq!(
        record.key(),
        [
            &Identity::Connector("headless-0".into()),
            &Identity::Connector("headless-1".into())
        ]
    );
    run.stop();

    let run = keeping(&file);
    assert_eq!(scale_of(&run, "headless-0"), 2.0);
    assert_eq!(scale_of(&run, "headless-1"), OUTPUTS[1].scale);
    run.stop();
}

/// A file that does not parse is refused whole: the outputs keep their defaults, and the next
/// applied configuration writes a file the reader takes.
#[test]
fn a_corrupt_file_changes_nothing() {
    let file = state_file("corrupt");
    std::fs::create_dir_all(file.parent().expect("a directory")).expect("dir");
    std::fs::write(&file, "version = 1\n[[set]]\n[[set.head]]\nconnector = 7\n").expect("seed");
    let mut run = keeping(&file);
    assert_eq!(scale_of(&run, "headless-0"), OUTPUTS[0].scale);
    let mut control_center = Local::control_center(&mut run);
    let (manager, serial) = control_center.output_manager(&mut run);
    let scaled = control_center.configure(&mut run, &manager, serial, "headless-1", |head| {
        head.set_scale(3.0)
    });
    assert_eq!(scaled, "succeeded");
    let text = std::fs::read_to_string(&file).expect("written");
    assert_eq!(parse(&text).expect("written anew").len(), 1);
    run.stop();
}

/// A record that names a mode the monitor does not list is refused whole: the other head's
/// scale, which it also names, is not applied either.
#[test]
fn a_record_with_an_unlisted_mode_is_refused_whole() {
    let file = state_file("unlisted");
    let mut run = keeping(&file);
    let mut control_center = Local::control_center(&mut run);
    let (manager, serial) = control_center.output_manager(&mut run);
    let scaled = control_center.configure(&mut run, &manager, serial, "headless-0", |head| {
        head.set_scale(2.0)
    });
    assert_eq!(scaled, "succeeded");
    run.stop();
    let text = std::fs::read_to_string(&file).expect("written");
    let width = OUTPUTS[1].width.to_string();
    std::fs::write(&file, text.replacen(&format!("[{width}, "), "[4097, ", 1)).expect("edited");

    let run = keeping(&file);
    assert_eq!(scale_of(&run, "headless-0"), OUTPUTS[0].scale);
    run.stop();
}
