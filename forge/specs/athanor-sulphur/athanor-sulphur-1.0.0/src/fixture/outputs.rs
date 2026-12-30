//! ADR-0159 and OS14: the output configuration kept across a restart (`output_state.rs`). A
//! configuration a client applies is written as the record of its set, which a compositor
//! started again on the same outputs applies; a corrupt file changes nothing. The parser's and
//! the checks' rules are `output_state.rs`'s unit tests.

use super::*;
use crate::output_state::{parse, Identity};
use smithay::output::Output;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// A file of this version that does not parse.
const CORRUPT: &str = "version = 1\n[[set]]\n[[set.head]]\nconnector = 7\n";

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

fn scale_of_output(output: &smithay::output::Output) -> f64 {
    output.current_scale().fractional_scale()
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
    std::fs::write(&file, CORRUPT).expect("seed");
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
    let aside = |name: &str| {
        std::fs::read_to_string(file.with_extension(name)).expect("the refused file is kept")
    };
    assert_eq!(aside("refused"), CORRUPT);

    // Another file refused later leaves the first where it is.
    let another = format!("{CORRUPT}# another\n");
    std::fs::write(&file, &another).expect("seed");
    control_center.pump(&mut run, "a new serial", |client, _| {
        client.output_serial != Some(serial)
    });
    let serial = control_center.client.output_serial.expect("a serial");
    let scaled = control_center.configure(&mut run, &manager, serial, "headless-1", |head| {
        head.set_scale(2.0)
    });
    assert_eq!(scaled, "succeeded");
    assert_eq!([aside("refused"), aside("refused-2")], [CORRUPT, &another]);
    run.stop();
}

/// A file this compositor may not replace stays as it is, and the configuration still applies:
/// one a newer version wrote, whatever that version added, and one that cannot be read now.
#[test]
fn a_file_of_a_newer_version_or_unreadable_is_never_written_over() {
    let newer = "version = 2\nlayout = \"grid\"\n";
    for readable in [true, false] {
        let file = state_file("kept");
        std::fs::create_dir_all(file.parent().expect("a directory")).expect("dir");
        if readable {
            std::fs::write(&file, newer).expect("seed");
        } else {
            // A link to itself: opening it fails, for root too.
            std::os::unix::fs::symlink(&file, &file).expect("a loop");
        }
        let mut run = keeping(&file);
        let mut control_center = Local::control_center(&mut run);
        let (manager, serial) = control_center.output_manager(&mut run);
        let scaled = control_center.configure(&mut run, &manager, serial, "headless-1", |head| {
            head.set_scale(3.0)
        });
        assert_eq!(scaled, "succeeded");
        let output = unplug(&mut run, "headless-1");
        let default = smithay::output::Scale::Fractional(OUTPUTS[1].scale);
        output.change_current_state(None, None, Some(default), None);
        crate::state::publish_output(&run.state.display_handle, &output);
        run.state.map_output(&output);
        run.state.restore_outputs();
        assert_eq!(
            scale_of(&run, "headless-1"),
            3.0,
            "the choice holds for the session: readable {readable}"
        );
        run.stop();
        if readable {
            assert_eq!(std::fs::read_to_string(&file).expect("there"), newer);
        } else {
            assert_eq!(std::fs::read_link(&file).expect("still the link"), file);
        }
        let aside = std::fs::symlink_metadata(file.with_extension("refused"));
        assert!(aside.is_err(), "not set aside: readable {readable}");
    }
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

/// The last monitor unplugged and plugged in again finds its record: an empty set forgets the
/// set last read, so the same set is looked up again rather than skipped.
#[test]
fn a_set_plugged_in_again_after_none_is_restored() {
    let file = state_file("replug");
    let mut run = keeping(&file);
    let mut control_center = Local::control_center(&mut run);
    let (manager, serial) = control_center.output_manager(&mut run);
    let scaled = control_center.configure(&mut run, &manager, serial, "headless-0", |head| {
        head.set_scale(2.0)
    });
    assert_eq!(scaled, "succeeded");
    let outputs: Vec<_> = run.state.space.outputs().cloned().collect();
    for output in &outputs {
        run.state.remove_output(output);
    }
    run.state.restore_outputs();
    assert_eq!(
        run.state.output_management.store.set, None,
        "an empty set forgets the last"
    );
    // Plugged in again at the monitor's default scale, as a new connector would come up.
    let default = smithay::output::Scale::Fractional(OUTPUTS[0].scale);
    let first = outputs
        .iter()
        .find(|output| output.name() == "headless-0")
        .expect("headless-0");
    first.change_current_state(None, None, Some(default), None);
    assert_eq!(scale_of_output(first), OUTPUTS[0].scale);
    for output in &outputs {
        run.state.map_output(output);
    }
    run.state.restore_outputs();
    assert_eq!(
        scale_of(&run, "headless-0"),
        2.0,
        "the record is applied again"
    );
    run.stop();
}

/// The names of the outputs shown.
fn shown(run: &Running) -> Vec<String> {
    run.state
        .space
        .outputs()
        .map(|output| output.name())
        .collect()
}

/// `name`'s monitor unplugged, as a scan of the connectors ends.
fn unplug(run: &mut Running, name: &str) -> Output {
    let output = run
        .state
        .space
        .outputs()
        .find(|output| output.name() == name)
        .cloned()
        .expect("the output");
    run.state.remove_output(&output);
    crate::state::withdraw_output(&run.state, &output);
    run.state.restore_outputs();
    output
}

/// Turns `name` off through output management, the other outputs left as they are.
fn turn_off(run: &mut Running, control_center: &mut Local, name: &str) {
    let (manager, serial) = control_center.output_manager(run);
    let disabled = control_center.configure_each(run, &manager, serial, |config, seen, qh| {
        if seen.name == name {
            config.disable_head(&seen.head);
        } else {
            config.enable_head(&seen.head, qh, ());
        }
    });
    assert_eq!(disabled, "succeeded");
}

/// With the only output shown unplugged, a monitor a configuration turned off is shown again, so
/// that the person is never left with every screen dark; the file keeps what they chose, and the
/// monitor that comes back finds it.
#[test]
fn the_last_output_shown_unplugged_shows_one_turned_off() {
    let file = state_file("last-shown");
    let mut run = keeping(&file);
    let mut control_center = Local::control_center(&mut run);
    turn_off(&mut run, &mut control_center, "headless-0");
    assert_eq!(shown(&run), ["headless-1"]);
    let chosen = std::fs::read_to_string(&file).expect("written");

    let output = unplug(&mut run, "headless-1");
    assert_eq!(shown(&run), ["headless-0"], "shown again");
    let first = run.state.space.outputs().next().expect("shown").clone();
    let area = run.state.space.output_geometry(&first).expect("placed");
    assert_eq!(area.loc, (0, 0).into());
    assert!(run.state.output_management.disabled.is_empty());
    let text = std::fs::read_to_string(&file).expect("there");
    assert_eq!(text, chosen, "nobody chose it: not stored");

    crate::state::publish_output(&run.state.display_handle, &output);
    run.state.map_output(&output);
    run.state.restore_outputs();
    assert_eq!(shown(&run), ["headless-1"], "the person's choice is back");
    run.stop();
}

/// A monitor that no longer offers the mode it had is shown in the one it prefers.
#[test]
fn an_output_turned_off_whose_mode_is_gone_is_shown_in_its_preferred_mode() {
    let mut run = Running::start(None);
    let mut control_center = Local::control_center(&mut run);
    turn_off(&mut run, &mut control_center, "headless-0");
    let off = run.state.output_management.disabled[0].clone();
    let had = off.current_mode().expect("a mode");
    let offered = smithay::output::Mode {
        size: (800, 600).into(),
        refresh: had.refresh,
    };
    off.delete_mode(had);
    off.set_preferred(offered);
    unplug(&mut run, "headless-1");
    assert_eq!(shown(&run), ["headless-0"]);
    assert_eq!(off.current_mode(), Some(offered));
    run.stop();
}

/// The same with no file to keep the configuration in, and with one that is refused.
#[test]
fn an_output_turned_off_is_shown_again_without_a_file() {
    for refused in [false, true] {
        let file = state_file("no-file");
        let mut run = Running::start(None);
        if refused {
            run.state.output_management.store.path = Some(file.clone());
        }
        let mut control_center = Local::control_center(&mut run);
        turn_off(&mut run, &mut control_center, "headless-0");
        if refused {
            std::fs::write(&file, CORRUPT).expect("spoilt");
        }
        unplug(&mut run, "headless-1");
        assert_eq!(shown(&run), ["headless-0"], "refused: {refused}");
        run.stop();
    }
}
