//! The manager's watchdog (doc_session.md, SN6): `WATCHDOG=1` reaches `$NOTIFY_SOCKET` only
//! while the main loop answers the logind thread's probes, with the bus or without it. The real
//! logind thread runs against a fake logind on a private `dbus-daemon`; the test is the main loop.
//!
//! `NOTIFY_SOCKET` and `WATCHDOG_USEC` are the process's: this binary has one test, which sets
//! them before any thread starts.

mod common;

use std::io::ErrorKind;
use std::os::unix::net::UnixDatagram;
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use athanor_lock::logind::{Call, Report};
use athanor_lock::state::Event;
use common::{Bus, Fake, Lock, Relay, Setup, Way, WAIT};

/// The manager's timeout, and the ping's period, a third of it.
const TIMEOUT: Duration = Duration::from_millis(900);
const PERIOD: Duration = Duration::from_millis(300);

/// How many `WATCHDOG=1` the socket holds now; any other message fails the test.
fn pings(socket: &UnixDatagram) -> usize {
    let mut buffer = [0u8; 64];
    let mut count = 0;
    loop {
        match socket.recv(&mut buffer) {
            Ok(read) => assert_eq!(&buffer[..read], b"WATCHDOG=1"),
            Err(error) if error.kind() == ErrorKind::WouldBlock => return count,
            Err(error) => panic!("recv: {error}"),
        }
        count += 1;
    }
}

/// The number of the next probe.
fn probe(lock: &mut Lock) -> u32 {
    loop {
        if let Report::Probe(number) = lock.next() {
            return number;
        }
    }
}

/// Answers every probe until a ping arrives.
fn answer_until_a_ping(lock: &mut Lock, socket: &UnixDatagram) {
    let deadline = Instant::now() + WAIT;
    while pings(socket) == 0 {
        assert!(
            Instant::now() < deadline,
            "no WATCHDOG=1 while the main loop answers"
        );
        let number = probe(lock);
        lock.call(Call::Alive(number));
        // The ping follows the answer at once; a later one is seen at the next turn.
        thread::sleep(PERIOD / 10);
    }
}

#[test]
fn a_ping_needs_the_main_loops_answer() {
    let dir = env::temp_dir().join(format!("athanor-lock-watchdog-{}", process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("notify");
    let socket = UnixDatagram::bind(&path).expect("bind");
    socket.set_nonblocking(true).expect("nonblocking");
    env::set_var("NOTIFY_SOCKET", &path);
    env::set_var("WATCHDOG_USEC", TIMEOUT.as_micros().to_string());

    let bus = Bus::start();
    let _fake = Fake::start(&bus, Setup::default());
    let relay = Relay::start(&bus);
    let mut lock = Lock::at(&relay.address);
    for _ in 0..3 {
        answer_until_a_ping(&mut lock, &socket);
    }

    // A main loop that stops: an answer already given may still bring one ping, then none.
    thread::sleep(PERIOD);
    pings(&socket);
    thread::sleep(PERIOD * 3);
    assert_eq!(
        pings(&socket),
        0,
        "WATCHDOG=1 with a main loop that does not answer"
    );

    // The answer to an older probe proves nothing about now.
    let deadline = Instant::now() + PERIOD * 3;
    while Instant::now() < deadline {
        let number = probe(&mut lock);
        lock.call(Call::Alive(number.wrapping_sub(1)));
    }
    assert_eq!(
        pings(&socket),
        0,
        "WATCHDOG=1 for the answer to an older probe"
    );

    // The main loop turns again.
    answer_until_a_ping(&mut lock, &socket);

    // Without the bus, attempts that end stand in for its answer (LP10).
    relay.close_all(Way::Closed);
    while lock.next() != Report::Event(Event::BusLost) {}
    pings(&socket);
    for _ in 0..3 {
        answer_until_a_ping(&mut lock, &socket);
    }

    // The main loop's answer is needed all the same.
    thread::sleep(PERIOD);
    pings(&socket);
    thread::sleep(PERIOD * 3);
    assert_eq!(
        pings(&socket),
        0,
        "WATCHDOG=1 without the bus and with a main loop that does not answer"
    );

    // So is the end of an attempt.
    let before = relay.count();
    relay.close_all(Way::Silent);
    let deadline = Instant::now() + WAIT;
    while relay.count() == before {
        assert!(Instant::now() < deadline, "no attempt");
        thread::sleep(PERIOD / 10);
    }
    let until = Instant::now() + PERIOD * 4;
    let mut late = 0;
    while Instant::now() < until {
        // What an attempt that ended before this one still allows is one ping.
        lock.answer_the_probes();
        late += pings(&socket);
        thread::sleep(PERIOD / 10);
    }
    assert!(late <= 1, "{late} WATCHDOG=1 during one attempt");

    relay.close_all(Way::Open);
    while !matches!(lock.next(), Report::Ready { .. }) {}
    pings(&socket);
    answer_until_a_ping(&mut lock, &socket);

    // The attempt that brought the bus back stands in for none of the next absence.
    relay.close_all(Way::Silent);
    while lock.next() != Report::Event(Event::BusLost) {}
    // A ping may have left just before the loss.
    pings(&socket);
    let until = Instant::now() + PERIOD * 4;
    while Instant::now() < until {
        lock.answer_the_probes();
        thread::sleep(PERIOD / 10);
    }
    assert_eq!(
        pings(&socket),
        0,
        "WATCHDOG=1 for an attempt that ended before the loss"
    );
    fs::remove_dir_all(&dir).expect("rmdir");
}
