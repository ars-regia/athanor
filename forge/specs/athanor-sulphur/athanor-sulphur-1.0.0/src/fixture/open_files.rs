//! The compositor raises its own limit on open files, and the programs it starts get the one it
//! was given.

use super::*;
use smithay::reexports::rustix::process::{getrlimit, Resource};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// Run again in a process of its own, since the limit is of the process and the other tests of
/// this one may have raised it already.
#[test]
fn a_started_program_gets_the_limit_the_compositor_was_given() {
    let status = Command::new("sh")
        .args(["-c", "ulimit -S -n 512 && exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().expect("executable"))
        .args(["--exact", "fixture::open_files::under_a_low_limit"])
        .args(["--ignored", "--nocapture"])
        .env("ATHANOR_LOW_LIMIT", "1")
        .status()
        .expect("the test runs again");
    assert!(status.success(), "{status}");
}

#[test]
#[ignore = "run by a_started_program_gets_the_limit_the_compositor_was_given"]
fn under_a_low_limit() {
    if std::env::var_os("ATHANOR_LOW_LIMIT").is_none() {
        return;
    }
    assert_eq!(getrlimit(Resource::Nofile).current, Some(512));
    crate::open_files::raise();
    let limit = getrlimit(Resource::Nofile);
    assert_eq!(limit.current, limit.maximum, "the compositor's own");

    let dir = x11_dir("open-files");
    let program = dir.join("program");
    let out = dir.join("program.out");
    std::fs::write(
        &program,
        "#!/bin/sh\necho \"$(ulimit -S -n) ${3-}\" > \"$0.tmp\" && mv \"$0.tmp\" \"$0.out\"\n",
    )
    .expect("program");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("mode");

    let status = crate::greeter_mode::command(&program, "wayland-1".as_ref())
        .status()
        .expect("the greeter's program");
    assert!(status.success(), "{status}");
    let greeter = std::fs::read_to_string(&out).expect("the limit it saw");
    std::fs::remove_file(&out).expect("remove");

    let mut run = Running::start(None);
    let number =
        crate::xwayland::start(&mut run.state, &dir, &dir, program, false).expect("display");
    // With more files open than the program may have, its display's socket is still within reach.
    let held: Vec<_> = (0..600)
        .map(|_| std::fs::File::open("/dev/null").expect("a file"))
        .collect();
    let _x11 = UnixStream::connect(dir.join(format!(".X11-unix/X{number}"))).expect("a client");
    run.until("the satellite exits", |state| {
        (state.x11.as_ref()).is_some_and(|x11| x11.starts == 1 && !x11.running)
    });
    let satellite = std::fs::read_to_string(&out).expect("the limit it saw");
    drop(held);
    run.stop();
    std::fs::remove_dir_all(&dir).expect("cleanup");
    assert_eq!(greeter.trim(), "512");
    let (limit, socket) = satellite.trim().split_once(' ').expect("two numbers");
    assert_eq!(limit, "512");
    let socket: u32 = socket.parse().expect("the socket's number");
    assert!(socket < 512, "past the program's limit: {socket}");
}
