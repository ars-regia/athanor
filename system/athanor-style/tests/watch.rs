//! The appearance's watch in a calloop loop, against a real dconf service on a private bus in
//! a private home (tests/common): a write by another client reaches the callback once, a write
//! of the same value never, and a write made before the loop runs the watch is not lost. A test binary of its own: the store is the process's environment.

mod common;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use athanor_style::appearance::{self, Appearance, Watch};
use calloop::EventLoop;

/// Turns `event_loop` for `wait`, or until `done` holds.
fn turn_until(event_loop: &mut EventLoop<'static, ()>, wait: Duration, done: impl Fn() -> bool) {
    let deadline = Instant::now() + wait;
    while !done() && Instant::now() < deadline {
        event_loop
            .dispatch(Some(Duration::from_millis(50)), &mut ())
            .expect("a turn");
    }
}

#[test]
fn a_write_by_another_client_reaches_the_callback_once() {
    let _session = common::Session::start("watch");
    let mut event_loop: EventLoop<'static, ()> = EventLoop::try_new().expect("a loop");
    // Made before dconf's directory exists: the watch follows its creation.
    let watch = Watch::new();
    let seen: Rc<RefCell<Vec<Appearance>>> = Rc::default();
    let log = seen.clone();
    appearance::watch(move |appearance| log.borrow_mut().push(appearance));

    // Written after the callback's first read and before the loop holds the watch, as between a
    // main's surfaces and its loop: the watch's insertion reports it.
    common::dconf(&[
        "write",
        "/org/gnome/desktop/interface/color-scheme",
        "'prefer-dark'",
    ]);
    event_loop
        .handle()
        .insert_source(watch, |_, _, _| {})
        .expect("the watch inserted");
    assert_eq!(
        seen.borrow().len(),
        1,
        "the insertion reports the change made before it"
    );
    // Anything late would arrive in this second.
    turn_until(&mut event_loop, Duration::from_secs(1), || false);
    let dark = Appearance {
        dark: true,
        ..Appearance::default()
    };
    assert_eq!(*seen.borrow(), [dark], "once, dark");

    common::dconf(&[
        "write",
        "/org/gnome/desktop/interface/color-scheme",
        "'prefer-dark'",
    ]);
    // A key that is not the appearance's changes the database, not the appearance.
    common::dconf(&[
        "write",
        "/org/gnome/desktop/interface/clock-format",
        "'12h'",
    ]);
    turn_until(&mut event_loop, Duration::from_secs(2), || false);
    assert_eq!(
        *seen.borrow(),
        [dark],
        "a write of the same value reaches it no time"
    );

    common::dconf(&[
        "write",
        "/org/gnome/desktop/a11y/interface/high-contrast",
        "true",
    ]);
    turn_until(&mut event_loop, Duration::from_secs(10), || {
        seen.borrow().len() > 1
    });
    let high_contrast = Appearance {
        high_contrast: true,
        ..dark
    };
    assert_eq!(*seen.borrow(), [dark, high_contrast]);
}
