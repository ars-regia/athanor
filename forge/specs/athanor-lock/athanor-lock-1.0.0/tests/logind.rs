//! The logind thread against a fake logind on a private `dbus-daemon`, with no display
//! (doc_lock_and_prompts.md, LP2, LP3, LP4).

mod common;

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use athanor_lock::logind::{Call, Power, Report, Status};
use athanor_lock::state::{Event, Fatal, Machine};
use athanor_trust_state::Badge;
use common::{Bus, Emit, Fake, Lock, Record, Refusal, Relay, Setup, Way};
use tokio::sync::Notify;

/// A lock whose logind thread found its session and reported it ready.
fn ready(setup: Setup) -> (Bus, Fake, Lock, Report) {
    let bus = Bus::start();
    let fake = Fake::start(&bus, setup);
    let mut lock = Lock::start(&bus);
    let report = lock.next();
    (bus, fake, lock, report)
}

/// As [`ready`], on a way to the bus that the test can close.
fn ready_through_a_relay() -> (Bus, Fake, Relay, Lock) {
    let bus = Bus::start();
    let fake = Fake::start(&bus, Setup::default());
    let relay = Relay::start(&bus);
    let mut lock = Lock::at(&relay.address);
    assert!(matches!(lock.next_but_status(), Report::Ready { .. }));
    assert_eq!(relay.count(), 4, "query, watch, trust and status");
    (bus, fake, relay, lock)
}

fn refused(setup: Setup) {
    let (_bus, _fake, mut lock, report) = ready(setup);
    assert_eq!(report, Report::Event(Event::Fatal(Fatal::NotOurSession)));
    // The guard's own, as the thread ends.
    assert_eq!(lock.next(), Report::Event(Event::Fatal(Fatal::LogindEnded)));
}

#[test]
fn a_wayland_session_of_this_uid_is_ready_with_its_locked_hint() {
    for locked_hint in [false, true] {
        let (_bus, _fake, _lock, report) = ready(Setup {
            locked_hint,
            ..Setup::default()
        });
        assert_eq!(
            report,
            Report::Ready {
                locked_hint,
                preparing_for_sleep: false
            }
        );
    }
}

#[test]
fn a_start_during_a_sleep_is_reported() {
    let (_bus, _fake, _lock, report) = ready(Setup {
        preparing_for_sleep: true,
        ..Setup::default()
    });
    assert_eq!(
        report,
        Report::Ready {
            locked_hint: false,
            preparing_for_sleep: true
        }
    );
}

#[test]
fn a_refused_inhibitor_is_not_fatal_during_a_sleep() {
    let (_bus, fake, mut lock, _) = ready(Setup {
        preparing_for_sleep: true,
        refuse_inhibit: Some(Refusal::OperationInProgress("asleep".into())),
        ..Setup::default()
    });
    lock.call(Call::TakeInhibitor);
    assert!(matches!(fake.record(), Record::Inhibit(_)));
    assert_eq!(lock.next(), Report::InhibitorRefused);
    assert!(fake.records.try_recv().is_err(), "asked again in the sleep");
    // The thread runs on: the end of the sleep arrives, and the inhibitor is then given.
    fake.emit(Emit::PrepareForSleep(false));
    assert_eq!(lock.next(), Report::Event(Event::PrepareForSleep(false)));
    lock.call(Call::TakeInhibitor);
    assert!(matches!(fake.record(), Record::Inhibit(_)));
    assert_eq!(lock.next(), Report::Inhibiting);
}

#[test]
fn an_inhibitor_logind_refuses_is_asked_three_times() {
    for (refuse_inhibits, expected) in [
        (2, Report::Inhibiting),
        (3, Report::Event(Event::Fatal(Fatal::LogindEnded))),
    ] {
        let (_bus, fake, mut lock, _) = ready(Setup {
            refuse_inhibits,
            ..Setup::default()
        });
        lock.call(Call::TakeInhibitor);
        assert_eq!(lock.next(), expected);
        for _ in 0..3 {
            assert!(matches!(fake.record(), Record::Inhibit(_)));
        }
        assert!(fake.records.try_recv().is_err(), "a fourth call");
    }
}

/// The inhibitor of an answer that comes after its call was given up is closed, and the signals
/// sent during the calls come after them, in their order.
#[test]
fn an_inhibitor_that_comes_too_late_is_closed_and_asked_again() {
    let (_bus, fake, mut lock, _) = ready(Setup {
        late_inhibits: 2,
        ..Setup::default()
    });
    lock.call(Call::TakeInhibitor);
    assert!(matches!(fake.record(), Record::Inhibit(_)));
    fake.emit(Emit::Lock);
    fake.emit(Emit::PrepareForSleep(true));
    assert_eq!(lock.next(), Report::Inhibiting);
    assert_eq!(lock.next(), Report::Event(Event::Lock));
    assert_eq!(lock.next(), Report::Event(Event::PrepareForSleep(true)));
    let records: Vec<_> = (0..4).map(|_| fake.record()).collect();
    let closed = records.iter().filter(|&record| *record == Record::Released);
    assert_eq!(closed.count(), 2, "{records:?}");
    assert!(fake.records.try_recv().is_err(), "the third is held");
    lock.call(Call::ReleaseInhibitor);
    assert_eq!(fake.record(), Record::Released);
}

/// The subscriptions follow logind's name to its new owner, and a locked machine sets the hint
/// that the new logind does not know.
#[test]
fn a_restarted_logind_is_told_the_hint_again() {
    let (_bus, fake, mut lock, _) = ready(Setup {
        locked_hint: true,
        ..Setup::default()
    });
    let (mut machine, _) = Machine::start(true);
    fake.emit(Emit::Restart);
    assert_eq!(lock.next(), Report::Event(Event::LogindRestarted));
    for action in machine.handle(Event::LogindRestarted) {
        lock.call(Call::of(action).expect("a call to logind"));
    }
    assert_eq!(fake.record(), Record::SetLockedHint(true));
    for (signal, event) in [
        (Emit::Lock, Event::Lock),
        (Emit::PrepareForSleep(true), Event::PrepareForSleep(true)),
        (Emit::PrepareForSleep(false), Event::PrepareForSleep(false)),
        (Emit::Unlock, Event::Unlock),
    ] {
        fake.emit(signal);
        assert_eq!(lock.next(), Report::Event(event));
    }
}

#[test]
fn a_hint_logind_refuses_is_asked_three_times() {
    for (refuse_hints, fatal) in [(2, false), (3, true)] {
        let (_bus, fake, mut lock, _) = ready(Setup {
            refuse_hints,
            ..Setup::default()
        });
        lock.call(Call::SetLockedHint(true));
        for _ in 0..3 {
            assert_eq!(fake.record(), Record::SetLockedHint(true));
        }
        fake.emit(Emit::Lock);
        let expected = if fatal {
            Event::Fatal(Fatal::LogindEnded)
        } else {
            Event::Lock
        };
        assert_eq!(lock.next(), Report::Event(expected));
        assert!(fake.records.try_recv().is_err(), "a fourth call");
    }
}

#[test]
fn a_session_that_is_not_wayland_is_fatal() {
    refused(Setup {
        kind: "x11",
        ..Setup::default()
    });
}

#[test]
fn a_session_of_another_uid_is_fatal() {
    refused(Setup {
        other_uid: true,
        ..Setup::default()
    });
}

#[test]
fn a_user_with_no_display_session_is_fatal() {
    refused(Setup {
        id: "",
        ..Setup::default()
    });
}

#[test]
fn lock_unlock_and_prepare_for_sleep_reach_the_main_loop() {
    let (_bus, fake, mut lock, report) = ready(Setup::default());
    assert!(matches!(report, Report::Ready { .. }));
    for (signal, event) in [
        (Emit::Lock, Event::Lock),
        (Emit::Unlock, Event::Unlock),
        (Emit::PrepareForSleep(true), Event::PrepareForSleep(true)),
        (Emit::PrepareForSleep(false), Event::PrepareForSleep(false)),
    ] {
        fake.emit(signal);
        assert_eq!(lock.next(), Report::Event(event));
    }
}

#[test]
fn set_locked_hint_is_called_on_the_session() {
    let (_bus, fake, lock, _) = ready(Setup::default());
    for hint in [true, false] {
        lock.call(Call::SetLockedHint(hint));
        assert_eq!(fake.record(), Record::SetLockedHint(hint));
    }
}

#[test]
fn the_sleep_inhibitor_is_taken_in_delay_mode_and_released_by_closing_it() {
    let (_bus, fake, mut lock, _) = ready(Setup::default());
    lock.call(Call::TakeInhibitor);
    assert_eq!(
        fake.record(),
        Record::Inhibit(
            [
                "sleep",
                "athanor-lock",
                "Lock the screen before sleep",
                "delay"
            ]
            .map(str::to_owned)
        )
    );
    // Held, which the lock's readiness waits for (doc_session.md, SN4).
    assert_eq!(lock.next(), Report::Inhibiting);
    lock.call(Call::ReleaseInhibitor);
    assert_eq!(fake.record(), Record::Released);
}

#[test]
fn a_lost_bus_ends_nothing() {
    let (mut bus, _fake, mut lock, report) = ready(Setup::default());
    assert!(matches!(report, Report::Ready { .. }));
    bus.kill();
    assert_eq!(lock.next_but_status(), Report::Event(Event::BusLost));
    // The thread still answers.
    lock.call(Call::AskSeal);
    assert_eq!(lock.next_but_status(), Report::Seal(Badge::Attention));
}

/// Either of the two that the lock cannot do without; all four are then opened anew.
#[test]
fn the_calls_or_the_signals_connection_closed_alone_is_the_loss_of_the_bus() {
    for index in [0, 1] {
        let (_bus, fake, relay, mut lock) = ready_through_a_relay();
        relay.close_one(index);
        assert_eq!(
            lock.next_but_status(),
            Report::Event(Event::BusLost),
            "connection {index}"
        );
        assert!(matches!(lock.next_but_status(), Report::Ready { .. }));
        assert_eq!(relay.count(), 8, "connection {index}");
        relay.wait_open(4);
        fake.emit(Emit::Lock);
        assert_eq!(lock.next_but_status(), Report::Event(Event::Lock));
    }
}

#[test]
fn the_seals_connection_closed_alone_is_a_seal_without_an_answer() {
    let (_bus, fake, relay, mut lock) = ready_through_a_relay();
    relay.close_one(2);
    relay.wait_open(3);
    lock.call(Call::AskSeal);
    assert_eq!(lock.next_but_status(), Report::Seal(Badge::Attention));
    fake.emit(Emit::Lock);
    assert_eq!(lock.next_but_status(), Report::Event(Event::Lock));
    assert_eq!(relay.count(), 4);
}

#[test]
fn the_status_connection_closed_alone_hides_the_battery_and_the_network() {
    let (_bus, fake, relay, mut lock) = ready_through_a_relay();
    relay.close_one(3);
    assert_eq!(lock.next(), Report::Status(Status::default()));
    fake.emit(Emit::Lock);
    assert_eq!(lock.next_but_status(), Report::Event(Event::Lock));
    assert_eq!(relay.count(), 4);
}

/// LP10: logind's state is read again, and the new inhibitor is taken before the old one closes.
/// What logind said meanwhile is not run late.
#[test]
fn the_return_reads_logind_again_and_changes_the_inhibitor_in_order() {
    let (_bus, fake, relay, mut lock) = ready_through_a_relay();
    lock.call(Call::TakeInhibitor);
    assert!(matches!(fake.record(), Record::Inhibit(_)));
    assert_eq!(lock.next_but_status(), Report::Inhibiting);

    relay.close_all(Way::Closed);
    assert_eq!(lock.next_but_status(), Report::Event(Event::BusLost));
    fake.emit(Emit::Lock);
    fake.emit(Emit::PrepareForSleep(true));
    thread::sleep(Duration::from_millis(500));
    assert!(
        fake.records.try_recv().is_err(),
        "the inhibitor is held while the bus is away"
    );

    relay.close_all(Way::Open);
    assert_eq!(
        lock.next_but_status(),
        Report::Ready {
            locked_hint: false,
            preparing_for_sleep: true
        }
    );
    lock.call(Call::SetLockedHint(true));
    lock.call(Call::TakeInhibitor);
    assert_eq!(lock.next_but_status(), Report::Inhibiting);
    assert_eq!(fake.record(), Record::SetLockedHint(true));
    assert!(matches!(fake.record(), Record::Inhibit(_)));
    assert_eq!(fake.record(), Record::Released);
    assert!(fake.records.try_recv().is_err());
}

/// The sleep that refuses the new inhibitor waits for the old one, so the lock says that it holds
/// one and lets it go once it shows (LP4, LP10).
#[test]
fn an_inhibitor_held_through_the_loss_is_let_go_in_a_sleep_that_refuses_a_new_one() {
    let bus = Bus::start();
    let fake = Fake::start(
        &bus,
        Setup {
            refuse_in_sleep: true,
            ..Setup::default()
        },
    );
    let relay = Relay::start(&bus);
    let mut lock = Lock::at(&relay.address);
    assert!(matches!(lock.next_but_status(), Report::Ready { .. }));
    lock.call(Call::TakeInhibitor);
    assert!(matches!(fake.record(), Record::Inhibit(_)));
    assert_eq!(lock.next_but_status(), Report::Inhibiting);

    relay.close_all(Way::Closed);
    assert_eq!(lock.next_but_status(), Report::Event(Event::BusLost));
    fake.emit(Emit::PrepareForSleep(true));
    relay.close_all(Way::Open);
    assert!(matches!(lock.next_but_status(), Report::Ready { .. }));
    lock.call(Call::TakeInhibitor);
    assert_eq!(lock.next_but_status(), Report::Inhibiting, "the old one");
    assert!(matches!(fake.record(), Record::Inhibit(_)));
    assert!(
        fake.records.try_recv().is_err(),
        "held until the lock shows"
    );
    lock.call(Call::ReleaseInhibitor);
    assert_eq!(fake.record(), Record::Released);

    // Refused with none held, then one taken after the sleep, and no other left open.
    lock.call(Call::TakeInhibitor);
    assert_eq!(lock.next_but_status(), Report::InhibitorRefused);
    assert!(matches!(fake.record(), Record::Inhibit(_)));
    fake.emit(Emit::PrepareForSleep(false));
    assert_eq!(
        lock.next_but_status(),
        Report::Event(Event::PrepareForSleep(false))
    );
    lock.call(Call::TakeInhibitor);
    assert_eq!(lock.next_but_status(), Report::Inhibiting);
    assert!(matches!(fake.record(), Record::Inhibit(_)));
    lock.call(Call::ReleaseInhibitor);
    assert_eq!(fake.record(), Record::Released);
    assert!(fake.records.try_recv().is_err());
}

#[test]
fn the_signals_before_the_loss_come_before_it_in_their_order() {
    let bus = Bus::start();
    let hold = Arc::new(Notify::new());
    let fake = Fake::start(
        &bus,
        Setup {
            hold_hints: Some(hold.clone()),
            ..Setup::default()
        },
    );
    let relay = Relay::start(&bus);
    let mut lock = Lock::at(&relay.address);
    assert!(matches!(lock.next_but_status(), Report::Ready { .. }));
    // The thread waits for this answer, so the signals wait behind it until the loss.
    lock.call(Call::SetLockedHint(true));
    assert_eq!(fake.record(), Record::SetLockedHint(true));
    let order = [
        (Emit::Lock, Event::Lock),
        (Emit::Unlock, Event::Unlock),
        (Emit::PrepareForSleep(true), Event::PrepareForSleep(true)),
        (Emit::PrepareForSleep(false), Event::PrepareForSleep(false)),
    ];
    let sent = order.iter().cycle().take(20);
    for (signal, _) in sent.clone() {
        fake.emit(*signal);
    }
    fake.emit(Emit::Settle);
    assert_eq!(fake.record(), Record::Settled);
    relay.close_one(0);
    // logind is free again for the return.
    hold.notify_one();
    let mut got = Vec::new();
    loop {
        match lock.next_but_status() {
            Report::Event(Event::BusLost) => break,
            report => got.push(report),
        }
    }
    let sent: Vec<Report> = sent.map(|(_, event)| Report::Event(*event)).collect();
    assert_eq!(got, sent);
    assert!(
        matches!(lock.next_but_status(), Report::Ready { .. }),
        "a signal from before the loss came after it"
    );
}

/// LP10: a call that fails because the bus went is not a refusal of logind.
#[test]
fn a_call_made_as_the_bus_goes_is_the_loss() {
    for call in [Call::SetLockedHint(true), Call::TakeInhibitor] {
        let (_bus, _fake, relay, mut lock) = ready_through_a_relay();
        relay.close_all(Way::Closed);
        lock.call(call);
        assert_eq!(
            lock.next_but_status(),
            Report::Event(Event::BusLost),
            "{call:?}"
        );
        relay.close_all(Way::Open);
        assert!(matches!(lock.next_but_status(), Report::Ready { .. }));
    }
}

#[test]
fn a_power_action_without_the_bus_is_refused() {
    let (_bus, _fake, relay, mut lock) = ready_through_a_relay();
    relay.close_all(Way::Closed);
    assert_eq!(lock.next_but_status(), Report::Event(Event::BusLost));
    lock.call(Call::Power(Power::Suspend));
    assert_eq!(lock.next_but_status(), Report::PowerRefused(Power::Suspend));
    relay.close_all(Way::Open);
    assert!(matches!(lock.next_but_status(), Report::Ready { .. }));
}

#[test]
fn the_question_about_the_bus_is_answered_by_the_bus_or_by_its_loss() {
    let (_bus, _fake, relay, mut lock) = ready_through_a_relay();
    lock.call(Call::AskBus);
    assert_eq!(lock.next_but_status(), Report::BusHeld);
    relay.close_all(Way::Closed);
    lock.call(Call::AskBus);
    assert_eq!(lock.next_but_status(), Report::Event(Event::BusLost));
    relay.close_all(Way::Open);
    assert!(matches!(lock.next_but_status(), Report::Ready { .. }));
}

#[test]
fn the_end_of_the_main_loop_ends_the_thread_without_the_bus_too() {
    let (_bus, _fake, relay, mut lock) = ready_through_a_relay();
    relay.close_all(Way::Closed);
    assert_eq!(lock.next_but_status(), Report::Event(Event::BusLost));
    let (calls, _) = tokio::sync::mpsc::unbounded_channel();
    drop(std::mem::replace(&mut lock.calls, calls));
    assert_eq!(
        lock.next_but_status(),
        Report::Event(Event::Fatal(Fatal::LogindEnded))
    );
}

#[test]
fn an_unreachable_bus_is_fatal() {
    let mut bus = Bus::start();
    bus.kill();
    let mut lock = Lock::start(&bus);
    assert_eq!(lock.next(), Report::Event(Event::Fatal(Fatal::BusLost)));
    assert_eq!(lock.next(), Report::Event(Event::Fatal(Fatal::LogindEnded)));
}

#[test]
fn the_end_of_the_main_loop_ends_the_thread_with_its_fatal_event() {
    let (_bus, _fake, mut lock, _) = ready(Setup::default());
    let (calls, _) = tokio::sync::mpsc::unbounded_channel();
    drop(std::mem::replace(&mut lock.calls, calls));
    assert_eq!(lock.next(), Report::Event(Event::Fatal(Fatal::LogindEnded)));
}

#[test]
fn signals_reach_the_main_loop_in_the_order_logind_sent_them() {
    let (_bus, fake, mut lock, _) = ready(Setup::default());
    let sent: Vec<(Emit, Event)> = (0..60)
        .map(|i| match i % 4 {
            0 => (Emit::Unlock, Event::Unlock),
            1 => (Emit::PrepareForSleep(true), Event::PrepareForSleep(true)),
            2 => (Emit::Lock, Event::Lock),
            _ => (Emit::PrepareForSleep(false), Event::PrepareForSleep(false)),
        })
        .collect();
    for (signal, _) in &sent {
        fake.emit(*signal);
    }
    let received: Vec<Report> = sent.iter().map(|_| lock.next()).collect();
    let expected: Vec<Report> = sent.iter().map(|(_, e)| Report::Event(*e)).collect();
    assert_eq!(received, expected);
}
