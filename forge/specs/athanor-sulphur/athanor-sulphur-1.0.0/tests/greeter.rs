//! The greeter's mode fails closed (doc_own_stack.md decision 41): in a cgroup that is no logind
//! session scope of its own, as this test's is in the shell rig, the binary exits 1 with the
//! cause in its log, before the backend, the socket and the program.

use std::process::{Command, Stdio};

#[test]
fn greeter_fail_closed_binary_starts_nothing() {
    let dir = std::env::temp_dir().join(format!("athanor-greeter-{}", std::process::id()));
    let runtime = dir.join("runtime");
    std::fs::create_dir_all(&runtime).expect("runtime dir");
    let marker = dir.join("ran");
    let program = dir.join("program");
    std::fs::write(&program, format!("#!/bin/sh\ntouch {}\n", marker.display()))
        .expect("program");
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").expect("cgroup");
    assert!(
        !cgroup.contains("/session-"),
        "the test runs in a logind session scope: run it in the shell rig ({cgroup})"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_athanor-sulphur"))
        .arg("--greeter")
        .arg(&program)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env_remove("NOTIFY_SOCKET")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::null())
        .output()
        .expect("the compositor runs");
    let log = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{log}");
    assert!(log.contains("is not a logind session scope"), "{log}");
    let left: Vec<_> = std::fs::read_dir(&runtime).expect("runtime").collect();
    assert!(left.is_empty(), "the runtime directory holds {left:?}");
    assert!(!marker.exists(), "the program ran");
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
