//! A write to a dconf service that never answers gives up in seconds instead of freezing the
//! caller's thread, on a private bus in a private home (tests/common). A test binary of its own:
//! the store is the process's environment.

mod common;

use std::io;
use std::time::{Duration, Instant};

use athanor_style::appearance;

#[test]
fn a_writer_that_does_not_answer_times_out() {
    let _session = common::Session::start("timeout");
    // Owns dconf's name before anything activates the real service, and serves nothing.
    let holder = zbus::block_on(async {
        let connection = zbus::Connection::session().await?;
        connection.request_name("ca.desrt.dconf").await?;
        Ok::<_, zbus::Error>(connection)
    })
    .expect("dconf's name on the private bus");
    let started = Instant::now();
    let error = appearance::apply(|choice| choice.dark = true, |_| Ok(()))
        .expect_err("a service that does not answer is an error");
    let waited = started.elapsed();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
    assert!(waited < Duration::from_secs(10), "gave up after {waited:?}");
    drop(holder);
}
