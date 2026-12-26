//! The sequence blank, off, lock request and its cancellation, and the check of every order to
//! lock (SD4). A pure state machine: events in, actions out. The caller owns the clocks, the
//! surfaces, the outputs and logind; a timer it was told to arm comes back as `FadeDone`,
//! `LockDue`, `LockCheckDue` or `LockLimit`.
//!
//! The lock request outlives the blank: input during the fade cancels it, input after the
//! outputs went off does not (the `LockDelay` timer keeps running).
//!
//! logind answers `LockSession` once it has sent the signal `Lock`, whether or not a lock
//! listens. So an order, the daemon's own or another program's, stays open until the session's
//! `LockedHint` is seen true, and an open order is sent again and again.
//!
//! Caller contract:
//! - a timer for which the sequence emitted `Cancel`, or that it armed again, must never deliver
//!   its earlier event late;
//! - logind's signals come in the order logind sent them.

use crate::timers::Hold;
use std::time::Duration;

/// The fade to opaque black (SD4, "Blank").
pub const FADE: Duration = Duration::from_secs(5);
/// From the outputs going off to the lock request (SD4, "Lock request").
pub const LOCK_DELAY: Duration = Duration::from_millis(500);
/// How long an open order is repeated while the outputs are on. Longer than a lock that hangs
/// takes to be back: 60 s of its watchdog, 30 s of restart wait, 15 s of start.
pub const LOCK_LIMIT: Duration = Duration::from_secs(120);
/// The failed check, counted from the order, at which the person is told: the third, about 14 s
/// after it.
const TOLD_AT: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Timer {
    Fade,
    LockDelay,
    /// The next read of the hint of an open order.
    LockCheck,
    /// The end of an open order while the outputs are on.
    LockLimit,
}

/// The session's `LockedHint` as the caller read it. A failed read is `Unknown`, which counts
/// as not locked: the fade runs and the lock is requested (fail closed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    Locked,
    Unlocked,
    Unknown,
}

impl Hint {
    fn locked(self) -> bool {
        self == Hint::Locked
    }
}

/// What gave an order to lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// The idle sequence.
    Idle,
    /// A `Lock` signal the sequence did not cause: a person, through any program.
    Person,
    /// A sleep that began with the session not locked.
    Sleep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// `idled` of the blank notification; `reduced_motion` is `enable-animations` false.
    BlankIdled { hint: Hint, reduced_motion: bool },
    /// `idled` of the suspend notification; `hold` is what the inhibitor table holds now. An
    /// `idled` already queued when an inhibitor came, before the notification was removed,
    /// suspends nothing (SD5).
    SuspendIdled { hold: Hold },
    /// `resumed` of the blank notification.
    Resumed,
    /// The blank notification was destroyed without a `resumed` (an inhibitor appeared, or it
    /// was recreated after a key change). The caller MUST send this before it destroys the
    /// notification. `hint` is the `LockedHint` read now.
    Withdrawn { hint: Hint },
    /// `Timer::Fade` has elapsed.
    FadeDone,
    /// `Timer::LockDelay` has elapsed; `hint` is the `LockedHint` read just now, so a session
    /// that locked during the fade is not asked to lock again.
    LockDue { hint: Hint },
    /// `Timer::LockCheck` has elapsed; `hint` is read just now.
    LockCheckDue { hint: Hint },
    /// `Timer::LockLimit` has elapsed.
    LockLimit,
    /// The daemon's own `LockSession` failed or was not answered in time.
    LockFailed,
    /// The session's `LockedHint` changed to this value.
    LockedHint(bool),
    /// logind's signal `Lock` for the session, whoever asked for it.
    LockSignal,
    /// logind's signal `Unlock` for the session.
    UnlockSignal,
    /// logind's `PrepareForSleep`: true as a sleep begins, false at the resume.
    Sleep(bool),
    /// logind is on the bus, at the start or again after it left; `hint` is read just now.
    Logind { hint: Hint },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// An overlay on every output, alpha rising to opaque black over `fade`; opaque at once
    /// when `fade` is zero.
    ShowOverlay {
        fade: Duration,
    },
    RemoveOverlay,
    /// `zwlr_output_power_v1` off / on on every output.
    OutputsOff,
    OutputsOn,
    /// Arms `timer`, in place of the time it was armed for, if any.
    Arm {
        timer: Timer,
        after: Duration,
    },
    Cancel(Timer),
    /// logind `LockSession(<id>)`; the caller answers `LockFailed` if it fails.
    LockSession,
    /// logind `Suspend(false)`.
    Suspend,
    /// The session is not locked about 14 s after the order: log a warning.
    LogLockFailure,
    /// Show now the notice of an order that was not carried out (the outputs are on).
    Notify(Origin),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Order {
    None,
    /// The idle order, not sent yet: `LockDelay` is armed.
    Pending,
    /// The session's `LockedHint` has not been seen true since the order. `LockCheck` is armed,
    /// or a sleep is in progress.
    Open {
        origin: Origin,
        /// How many times the lock was asked for: each one is followed by one check.
        asked: u8,
        /// The person was told, or will be at the wake.
        told: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Phase {
    Awake,
    Fading,
    Off,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Sequence {
    phase: Phase,
    order: Order,
    /// The latest `LockedHint` seen.
    locked: bool,
    /// Between `PrepareForSleep` true and false.
    sleeping: bool,
    /// The daemon's own calls whose `Lock` signal has not come back yet. A signal beyond them
    /// is another program's.
    echoes: u8,
    overlay: bool,
    /// An order was not carried out while the outputs were off or fading: its notice waits for
    /// the wake.
    notice_due: Option<Origin>,
}

/// From the time number `asked` that the lock was asked for to its check: 2, 4, 8, 16, then 30 s.
fn check_after(asked: u8) -> Duration {
    Duration::from_secs(match asked {
        0 | 1 => 2,
        2 => 4,
        3 => 8,
        4 => 16,
        _ => 30,
    })
}

impl Default for Sequence {
    fn default() -> Self {
        Self::new()
    }
}

impl Sequence {
    pub fn new() -> Self {
        Sequence {
            phase: Phase::Awake,
            order: Order::None,
            locked: false,
            sleeping: false,
            echoes: 0,
            overlay: false,
            notice_due: None,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn handle(&mut self, event: Event) -> Vec<Action> {
        match event {
            Event::SuspendIdled { hold: Hold::None } => vec![Action::Suspend],
            Event::SuspendIdled { .. } => Vec::new(),
            Event::BlankIdled {
                hint,
                reduced_motion,
            } if self.phase == Phase::Awake => self.blank(hint, reduced_motion),
            Event::FadeDone if self.phase == Phase::Fading => {
                self.phase = Phase::Off;
                let mut out = vec![Action::OutputsOff];
                out.extend(self.arm_lock());
                out
            }
            Event::Resumed => self.wake(),
            Event::Withdrawn { hint } => self.withdrawn(hint),
            Event::LockDue { hint } if self.order == Order::Pending => {
                self.order = Order::None;
                let mut out = self.saw(hint);
                if !hint.locked() {
                    out.extend(self.ask(Origin::Idle, 0, false));
                }
                out
            }
            Event::LockCheckDue { hint } => self.check(hint),
            Event::LockLimit if self.phase != Phase::Off => self.close(),
            Event::LockFailed => {
                self.echoes = self.echoes.saturating_sub(1);
                Vec::new()
            }
            Event::LockedHint(true) => self.saw(Hint::Locked),
            Event::LockedHint(false) => self.saw(Hint::Unlocked),
            Event::LockSignal => self.lock_signal(),
            Event::UnlockSignal => self.close(),
            Event::Sleep(true) => self.sleep(),
            Event::Sleep(false) => self.resume(),
            Event::Logind { hint } => {
                // Of what the last logind was asked or began, nothing will come any more.
                self.echoes = 0;
                self.locked = false;
                let mut out = self.saw(hint);
                out.extend(self.resume());
                out
            }
            // A duplicate `idled`, or a timer that was cancelled in flight.
            _ => Vec::new(),
        }
    }

    fn arm_lock(&mut self) -> Option<Action> {
        // An order still open from before goes on; it is not doubled.
        if self.order != Order::None {
            return None;
        }
        if self.sleeping {
            self.hold(Origin::Idle, false);
            return None;
        }
        self.order = Order::Pending;
        Some(Action::Arm {
            timer: Timer::LockDelay,
            after: LOCK_DELAY,
        })
    }

    fn blank(&mut self, hint: Hint, reduced_motion: bool) -> Vec<Action> {
        let mut out = self.saw(hint);
        if hint.locked() {
            // The compositor shows only the lock surface: no overlay, no fade, outputs off
            // now, and no lock request.
            self.phase = Phase::Off;
            out.push(Action::OutputsOff);
            return out;
        }
        self.overlay = true;
        if reduced_motion {
            // Opaque at once, the outputs off at once, the lock request 500 ms later.
            self.phase = Phase::Off;
            out.push(Action::ShowOverlay {
                fade: Duration::ZERO,
            });
            out.push(Action::OutputsOff);
            out.extend(self.arm_lock());
            return out;
        }
        self.phase = Phase::Fading;
        out.push(Action::ShowOverlay { fade: FADE });
        out.push(Action::Arm {
            timer: Timer::Fade,
            after: FADE,
        });
        out
    }

    /// The hint as read or as its signal tells it. True closes the order; a failed read tells
    /// nothing.
    fn saw(&mut self, hint: Hint) -> Vec<Action> {
        match hint {
            Hint::Locked => {
                self.locked = true;
                self.close()
            }
            Hint::Unlocked => {
                self.locked = false;
                Vec::new()
            }
            Hint::Unknown => Vec::new(),
        }
    }

    /// The order was carried out, revoked, or repeated for as long as it is.
    fn close(&mut self) -> Vec<Action> {
        self.echoes = 0;
        match std::mem::replace(&mut self.order, Order::None) {
            Order::None => Vec::new(),
            Order::Pending => vec![Action::Cancel(Timer::LockDelay)],
            Order::Open { .. } => vec![
                Action::Cancel(Timer::LockCheck),
                Action::Cancel(Timer::LockLimit),
            ],
        }
    }

    /// Calls `LockSession`, for the time number `asked` + 1 of this order.
    fn ask(&mut self, origin: Origin, asked: u8, told: bool) -> Vec<Action> {
        let asked = asked.saturating_add(1);
        self.echoes = self.echoes.saturating_add(1);
        let mut out = vec![Action::LockSession];
        out.extend(self.opened(origin, asked, told));
        out
    }

    /// The order was given now for the time number `asked`: the check of it, and for the first
    /// time the limit.
    fn opened(&mut self, origin: Origin, asked: u8, told: bool) -> Vec<Action> {
        self.order = Order::Open {
            origin,
            asked,
            told,
        };
        let mut out = vec![Action::Arm {
            timer: Timer::LockCheck,
            after: check_after(asked),
        }];
        if asked == 1 {
            out.extend(self.arm_limit());
        }
        out
    }

    /// Two minutes from now, for an open order with the outputs on. With the outputs off the
    /// order has no end; the wake arms the limit.
    fn arm_limit(&self) -> Option<Action> {
        let open = matches!(self.order, Order::Open { .. }) && !self.sleeping;
        (open && self.phase != Phase::Off).then_some(Action::Arm {
            timer: Timer::LockLimit,
            after: LOCK_LIMIT,
        })
    }

    /// The hint read for an open order.
    fn check(&mut self, hint: Hint) -> Vec<Action> {
        let mut out = self.saw(hint);
        let Order::Open {
            origin,
            asked,
            told,
        } = self.order
        else {
            return out;
        };
        if self.sleeping {
            return out;
        }
        let failed = asked >= TOLD_AT && !told;
        out.extend(self.ask(origin, asked, told || failed));
        if failed {
            out.push(Action::LogLockFailure);
            if self.phase == Phase::Awake {
                out.push(Action::Notify(origin));
            } else {
                // Under the overlay of a fade, or with the outputs off, nobody would see it.
                self.notice_due = Some(origin);
            }
        }
        out
    }

    /// logind told the lock to lock: the answer to a call of the daemon's own, or the order of
    /// another program.
    fn lock_signal(&mut self) -> Vec<Action> {
        if self.echoes > 0 {
            self.echoes = self.echoes.saturating_sub(1);
            return Vec::new();
        }
        if self.locked {
            return Vec::new();
        }
        if let Order::Open { .. } = self.order {
            // Repeated already; the time it is repeated for counts from the latest order.
            return self.arm_limit().into_iter().collect();
        }
        let mut out = self.close();
        if self.sleeping {
            self.hold(Origin::Person, false);
        } else {
            out.extend(self.opened(Origin::Person, 1, false));
        }
        out
    }

    /// A sleep begins. No call is made before the resume, where an order that is still open is
    /// checked first.
    fn sleep(&mut self) -> Vec<Action> {
        let (origin, told) = match self.order {
            Order::Open { origin, told, .. } => (origin, told),
            _ => (Origin::Sleep, false),
        };
        let out = self.close();
        self.sleeping = true;
        self.hold(origin, told);
        out
    }

    /// An order in a sleep: nothing is sent before the resume, which reads the hint first. A
    /// session that is locked already needs none.
    fn hold(&mut self, origin: Origin, told: bool) {
        if !self.locked {
            self.order = Order::Open {
                origin,
                asked: 0,
                told,
            };
        }
    }

    /// The sleep is over, or its logind is gone: the hint of an open order is read at once.
    fn resume(&mut self) -> Vec<Action> {
        self.sleeping = false;
        if !matches!(self.order, Order::Open { .. }) {
            return Vec::new();
        }
        vec![Action::Arm {
            timer: Timer::LockCheck,
            after: Duration::ZERO,
        }]
    }

    /// Input. During the fade it cancels everything; once the outputs are off it only wakes
    /// them, and a lock request already armed still happens. It never ends an open order.
    fn wake(&mut self) -> Vec<Action> {
        let mut out = Vec::new();
        match self.phase {
            Phase::Awake => return out,
            Phase::Fading => out.push(Action::Cancel(Timer::Fade)),
            Phase::Off => {}
        }
        self.finish_wake(&mut out);
        out
    }

    /// The notification is gone, so no `resumed` will come. Fails closed.
    fn withdrawn(&mut self, hint: Hint) -> Vec<Action> {
        let mut out = self.saw(hint);
        match self.phase {
            Phase::Awake => return out,
            Phase::Fading => out.push(Action::Cancel(Timer::Fade)),
            Phase::Off => {
                if self.order == Order::Pending {
                    out.extend(self.close());
                    out.extend(self.ask(Origin::Idle, 0, false));
                }
            }
        }
        self.finish_wake(&mut out);
        out
    }

    fn finish_wake(&mut self, out: &mut Vec<Action>) {
        let was = std::mem::replace(&mut self.phase, Phase::Awake);
        if was == Phase::Off {
            out.push(Action::OutputsOn);
        }
        if self.overlay {
            out.push(Action::RemoveOverlay);
        }
        if let Some(origin) = self.notice_due.take() {
            out.push(Action::Notify(origin));
        }
        self.overlay = false;
        if was == Phase::Off {
            out.extend(self.arm_limit());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, HashSet};

    const BLANK: Event = Event::BlankIdled {
        hint: Hint::Unlocked,
        reduced_motion: false,
    };
    const REDUCED: Event = Event::BlankIdled {
        hint: Hint::Unlocked,
        reduced_motion: true,
    };
    const DUE: Event = Event::LockDue {
        hint: Hint::Unlocked,
    };
    const ARM_LOCK: Action = Action::Arm {
        timer: Timer::LockDelay,
        after: LOCK_DELAY,
    };

    /// The lock asked for the time number `asked`, and its check.
    fn ask(asked: u8) -> Vec<Action> {
        vec![Action::LockSession, arm_check(check_after(asked))]
    }

    fn arm_check(after: Duration) -> Action {
        Action::Arm {
            timer: Timer::LockCheck,
            after,
        }
    }

    const ARM_LIMIT: Action = Action::Arm {
        timer: Timer::LockLimit,
        after: LOCK_LIMIT,
    };
    const NOT_LOCKED: Event = Event::LockCheckDue {
        hint: Hint::Unlocked,
    };
    const CLOSED: [Action; 2] = [
        Action::Cancel(Timer::LockCheck),
        Action::Cancel(Timer::LockLimit),
    ];

    /// An idle order sent with the outputs off.
    fn off_and_asked() -> Sequence {
        let mut s = Sequence::new();
        assert_eq!(run(&mut s, &[BLANK, Event::FadeDone, DUE])[4..], ask(1));
        s
    }

    /// How many times the lock is asked for in `actions`.
    fn asks(actions: &[Action]) -> usize {
        actions
            .iter()
            .filter(|a| **a == Action::LockSession)
            .count()
    }

    fn run(s: &mut Sequence, evs: &[Event]) -> Vec<Action> {
        evs.iter().flat_map(|e| s.handle(*e)).collect()
    }

    #[test]
    fn full_sequence_fades_turns_off_then_locks_once() {
        let mut s = Sequence::new();
        assert_eq!(
            s.handle(BLANK),
            vec![
                Action::ShowOverlay { fade: FADE },
                Action::Arm {
                    timer: Timer::Fade,
                    after: FADE
                }
            ]
        );
        assert_eq!(s.phase(), Phase::Fading);
        assert_eq!(
            s.handle(Event::FadeDone),
            vec![Action::OutputsOff, ARM_LOCK]
        );
        assert_eq!(s.handle(DUE), ask(1));
        assert!(s.handle(DUE).is_empty());
    }

    #[test]
    fn resumed_during_the_fade_cancels_everything_and_no_lock_follows() {
        let mut s = Sequence::new();
        s.handle(BLANK);
        assert_eq!(
            s.handle(Event::Resumed),
            vec![Action::Cancel(Timer::Fade), Action::RemoveOverlay]
        );
        assert_eq!(s.phase(), Phase::Awake);
        assert!(run(&mut s, &[Event::FadeDone, DUE]).is_empty());
    }

    #[test]
    fn resumed_after_off_wakes_the_outputs_but_the_lock_still_happens() {
        let mut s = Sequence::new();
        run(&mut s, &[BLANK, Event::FadeDone]);
        assert_eq!(
            s.handle(Event::Resumed),
            vec![Action::OutputsOn, Action::RemoveOverlay]
        );
        assert_eq!(s.phase(), Phase::Awake);
        let mut asked = ask(1);
        asked.push(ARM_LIMIT);
        assert_eq!(s.handle(DUE), asked);
    }

    #[test]
    fn reduced_motion_resumed_before_the_lock_request_still_locks() {
        let mut s = Sequence::new();
        s.handle(REDUCED);
        assert_eq!(
            s.handle(Event::Resumed),
            vec![Action::OutputsOn, Action::RemoveOverlay]
        );
        let mut asked = ask(1);
        asked.push(ARM_LIMIT);
        assert_eq!(s.handle(DUE), asked);
    }

    #[test]
    fn resumed_after_the_lock_request_wakes_the_outputs() {
        let mut s = Sequence::new();
        run(&mut s, &[BLANK, Event::FadeDone, DUE]);
        assert_eq!(
            s.handle(Event::Resumed),
            vec![Action::OutputsOn, Action::RemoveOverlay, ARM_LIMIT]
        );
        assert_eq!(s.phase(), Phase::Awake);
    }

    #[test]
    fn a_new_period_starts_clean_after_a_cancellation() {
        let mut s = Sequence::new();
        s.handle(BLANK);
        s.handle(Event::Resumed);
        assert_eq!(s.handle(BLANK).len(), 2);
    }

    #[test]
    fn locked_session_skips_fade_and_lock_request() {
        let mut s = Sequence::new();
        let locked = Event::BlankIdled {
            hint: Hint::Locked,
            reduced_motion: false,
        };
        assert_eq!(s.handle(locked), vec![Action::OutputsOff]);
        assert!(s.handle(DUE).is_empty());
        assert_eq!(s.handle(Event::Resumed), vec![Action::OutputsOn]);
    }

    #[test]
    fn a_session_that_locks_during_the_fade_is_not_asked_to_lock() {
        let mut s = Sequence::new();
        run(&mut s, &[BLANK, Event::FadeDone]);
        assert!(s.handle(Event::LockDue { hint: Hint::Locked }).is_empty());
        assert!(s.handle(DUE).is_empty());
        assert_eq!(
            s.handle(Event::Resumed),
            vec![Action::OutputsOn, Action::RemoveOverlay]
        );
    }

    #[test]
    fn an_unknown_hint_counts_as_not_locked() {
        let mut s = Sequence::new();
        let unknown = Event::BlankIdled {
            hint: Hint::Unknown,
            reduced_motion: false,
        };
        assert_eq!(s.handle(unknown)[0], Action::ShowOverlay { fade: FADE });
        s.handle(Event::FadeDone);
        assert_eq!(
            s.handle(Event::LockDue {
                hint: Hint::Unknown
            }),
            ask(1)
        );
    }

    #[test]
    fn reduced_motion_is_opaque_at_once_and_locks_500_ms_later() {
        let mut s = Sequence::new();
        assert_eq!(
            s.handle(REDUCED),
            vec![
                Action::ShowOverlay {
                    fade: Duration::ZERO
                },
                Action::OutputsOff,
                ARM_LOCK
            ]
        );
        assert_eq!(s.handle(DUE), ask(1));
    }

    #[test]
    fn resumed_when_awake_and_duplicate_idled_do_nothing() {
        let mut s = Sequence::new();
        assert!(s.handle(Event::Resumed).is_empty());
        s.handle(BLANK);
        assert!(s.handle(BLANK).is_empty());
    }

    const IDLE: Event = Event::SuspendIdled { hold: Hold::None };

    #[test]
    fn a_held_inhibitor_suspends_nothing_and_keeps_the_blank() {
        let mut s = Sequence::new();
        for hold in [Hold::SuspendOnly, Hold::All] {
            assert!(
                s.handle(Event::SuspendIdled { hold }).is_empty(),
                "{hold:?}"
            );
        }
        assert_eq!(s.handle(BLANK)[0], Action::ShowOverlay { fade: FADE });
        assert!(s
            .handle(Event::SuspendIdled {
                hold: Hold::SuspendOnly
            })
            .is_empty());
        assert_eq!(s.phase(), Phase::Fading);
        assert_eq!(s.handle(IDLE), vec![Action::Suspend]);
    }

    #[test]
    fn suspend_is_independent_of_the_blank() {
        let mut s = Sequence::new();
        assert_eq!(s.handle(IDLE), vec![Action::Suspend]);
        s.handle(BLANK);
        assert_eq!(s.handle(IDLE), vec![Action::Suspend]);
        assert_eq!(s.phase(), Phase::Fading);
    }

    #[test]
    fn suspend_while_off_with_the_lock_pending_leaves_the_lock_alone() {
        let mut s = Sequence::new();
        run(&mut s, &[BLANK, Event::FadeDone]);
        assert_eq!(s.handle(IDLE), vec![Action::Suspend]);
        assert_eq!(s.phase(), Phase::Off);
        assert_eq!(s.handle(DUE), ask(1));
    }

    #[test]
    fn withdrawn_while_fading_behaves_as_resumed() {
        let mut s = Sequence::new();
        s.handle(BLANK);
        assert_eq!(
            s.handle(Event::Withdrawn {
                hint: Hint::Unlocked
            }),
            vec![Action::Cancel(Timer::Fade), Action::RemoveOverlay]
        );
        assert!(s.handle(DUE).is_empty());
    }

    #[test]
    fn withdrawn_while_off_locks_now_then_wakes() {
        let mut s = Sequence::new();
        run(&mut s, &[BLANK, Event::FadeDone]);
        assert_eq!(
            s.handle(Event::Withdrawn {
                hint: Hint::Unlocked
            }),
            vec![
                Action::Cancel(Timer::LockDelay),
                Action::LockSession,
                arm_check(check_after(1)),
                Action::OutputsOn,
                Action::RemoveOverlay,
                ARM_LIMIT
            ]
        );
        assert_eq!(s.phase(), Phase::Awake);
        assert!(s.handle(DUE).is_empty());
        // The immediate request is checked as any other.
        assert_eq!(s.handle(NOT_LOCKED), ask(2));
    }

    #[test]
    fn withdrawn_while_off_skips_the_lock_for_a_locked_session() {
        let mut s = Sequence::new();
        run(&mut s, &[BLANK, Event::FadeDone]);
        assert_eq!(
            s.handle(Event::Withdrawn { hint: Hint::Locked }),
            vec![
                Action::Cancel(Timer::LockDelay),
                Action::OutputsOn,
                Action::RemoveOverlay
            ]
        );
    }

    #[test]
    fn withdrawn_after_the_lock_request_only_wakes() {
        let mut s = Sequence::new();
        run(&mut s, &[BLANK, Event::FadeDone, DUE]);
        assert_eq!(
            s.handle(Event::Withdrawn {
                hint: Hint::Unlocked
            }),
            vec![Action::OutputsOn, Action::RemoveOverlay, ARM_LIMIT]
        );
    }

    #[test]
    fn withdrawn_when_awake_does_nothing() {
        let mut s = Sequence::new();
        assert!(s
            .handle(Event::Withdrawn {
                hint: Hint::Unlocked
            })
            .is_empty());
    }

    /// logind's answer to `LockSession` is no event: only the hint closes the order.
    #[test]
    fn an_order_is_open_until_the_hint_is_true() {
        let mut s = off_and_asked();
        assert!(s.handle(Event::LockSignal).is_empty(), "the echo");
        assert_eq!(s.handle(NOT_LOCKED), ask(2));
        assert_eq!(s.handle(Event::LockedHint(true)), CLOSED);
        assert!(s.handle(NOT_LOCKED).is_empty());
        // Read true at the check, before its signal: the same.
        let mut s = off_and_asked();
        let locked = Event::LockCheckDue { hint: Hint::Locked };
        assert_eq!(s.handle(locked), CLOSED);
        assert!(s.handle(NOT_LOCKED).is_empty());
    }

    #[test]
    fn an_unconfirmed_order_is_repeated_while_the_outputs_are_off() {
        let mut s = off_and_asked();
        let mut waits = Vec::new();
        for _ in 0..500 {
            assert!(s.handle(Event::LockLimit).is_empty(), "no end while off");
            let actions = s.handle(NOT_LOCKED);
            assert_eq!(asks(&actions), 1);
            waits.extend(actions.iter().filter_map(|a| match a {
                Action::Arm {
                    timer: Timer::LockCheck,
                    after,
                } => Some(after.as_secs()),
                _ => None,
            }));
        }
        assert_eq!(waits[..5], [4, 8, 16, 30, 30]);
        assert_eq!(waits.len(), 500);
        assert!(waits[3..].iter().all(|wait| *wait == 30));
    }

    /// An unreadable hint is a failed check, and a failed call is repeated like any other.
    #[test]
    fn an_unreadable_hint_and_a_failed_call_are_repeated() {
        let mut s = off_and_asked();
        assert!(s.handle(Event::LockFailed).is_empty());
        let unknown = Event::LockCheckDue {
            hint: Hint::Unknown,
        };
        assert_eq!(s.handle(unknown), ask(2));
    }

    /// Covers an unlock the sequence has seen, by the hint or by logind's signal: no order is
    /// sent after it. An order already on its way to logind when the unlock comes is not
    /// covered: the sequence cannot call it back.
    #[test]
    fn an_unlock_is_never_followed_by_an_order() {
        for unlock in [
            &[Event::LockedHint(true), Event::LockedHint(false)][..],
            &[Event::UnlockSignal],
        ] {
            let mut s = Sequence::new();
            let before = run(
                &mut s,
                &[BLANK, Event::FadeDone, DUE, Event::LockSignal, NOT_LOCKED],
            );
            assert_eq!(asks(&before), 2, "the lock was asked for before");
            run(&mut s, unlock);
            let after = run(
                &mut s,
                &[
                    NOT_LOCKED,
                    DUE,
                    Event::Resumed,
                    NOT_LOCKED,
                    Event::LockLimit,
                    Event::Logind {
                        hint: Hint::Unlocked,
                    },
                    NOT_LOCKED,
                ],
            );
            assert_eq!(after, [Action::OutputsOn, Action::RemoveOverlay]);
        }
    }

    #[test]
    fn activity_does_not_stop_the_repeats() {
        let mut s = off_and_asked();
        let wake = s.handle(Event::Resumed);
        assert_eq!(wake.last(), Some(&ARM_LIMIT));
        assert_eq!(s.handle(NOT_LOCKED), ask(2));
        assert!(s.handle(Event::Resumed).is_empty());
        assert_eq!(s.handle(NOT_LOCKED), ask(3));
    }

    /// The limit counts from the order, and again from a wake.
    #[test]
    fn a_wake_gives_an_open_order_two_more_minutes() {
        let mut s = Sequence::new();
        let mut order = vec![arm_check(check_after(1)), ARM_LIMIT];
        assert_eq!(s.handle(Event::LockSignal), order);
        // Off before the limit passes: it ends nothing, and the wake arms it anew.
        s.handle(REDUCED);
        assert!(s.handle(Event::LockLimit).is_empty());
        assert_eq!(s.handle(NOT_LOCKED), ask(2));
        assert_eq!(s.handle(Event::Resumed).last(), Some(&ARM_LIMIT));
        assert_eq!(s.handle(NOT_LOCKED), ask(3));
        // Passed with the outputs on, it ends the order; the next order starts from the start.
        assert_eq!(s.handle(Event::LockLimit), CLOSED);
        assert!(s.handle(NOT_LOCKED).is_empty());
        assert_eq!(s.handle(Event::LockSignal), order);
        // An order given again counts from the latest one, and hurries no check.
        order.remove(0);
        assert_eq!(s.handle(Event::LockSignal), order);
    }

    #[test]
    fn an_order_of_another_program_is_checked() {
        let mut s = Sequence::new();
        assert_eq!(
            s.handle(Event::LockSignal),
            [arm_check(check_after(1)), ARM_LIMIT]
        );
        assert_eq!(s.handle(NOT_LOCKED), ask(2));
        assert_eq!(s.handle(Event::LockedHint(true)), CLOSED);
        // The lock listens and is locked: nothing to check.
        assert!(s.handle(Event::LockSignal).is_empty());
        // Unlocked, and ordered again.
        assert!(s.handle(Event::LockedHint(false)).is_empty());
        assert_eq!(s.handle(Event::LockSignal).len(), 2);
    }

    /// The order of another program in the half second before the idle order replaces it.
    #[test]
    fn an_order_before_the_idle_order_is_the_only_one() {
        let mut s = Sequence::new();
        run(&mut s, &[BLANK, Event::FadeDone]);
        assert_eq!(
            s.handle(Event::LockSignal),
            [Action::Cancel(Timer::LockDelay), arm_check(check_after(1))]
        );
        assert!(s.handle(DUE).is_empty());
    }

    const CHECK_NOW: Action = Action::Arm {
        timer: Timer::LockCheck,
        after: Duration::ZERO,
    };

    /// No order was given and `blank-after` plays no part: the sleep itself opens one.
    #[test]
    fn a_resume_locks_a_session_the_sleep_left_open() {
        let mut s = Sequence::new();
        assert!(s.handle(Event::Sleep(true)).is_empty());
        assert!(s.handle(Event::LockSignal).is_empty(), "no call in a sleep");
        assert_eq!(s.handle(Event::Sleep(false)), [CHECK_NOW]);
        let mut first = ask(1);
        first.push(ARM_LIMIT);
        assert_eq!(s.handle(NOT_LOCKED), first);
        assert_eq!(s.handle(NOT_LOCKED), ask(2));
    }

    /// The lock locks during the sleep and the owner unlocks at the resume.
    #[test]
    fn a_resume_after_an_unlock_locks_nothing() {
        let mut s = Sequence::new();
        let sleep = [Event::Sleep(true), Event::LockedHint(true)];
        assert_eq!(run(&mut s, &sleep), CLOSED);
        let resume = [
            Event::LockedHint(false),
            Event::Sleep(false),
            NOT_LOCKED,
            Event::LockedHint(false),
        ];
        assert!(run(&mut s, &resume).is_empty());
    }

    /// Locked before the sleep and unlocked right at the resume, before the sleep's end is told.
    #[test]
    fn a_session_locked_before_the_sleep_and_unlocked_at_the_resume_stays_unlocked() {
        let mut s = Sequence::new();
        let events = [
            Event::LockedHint(true),
            Event::Sleep(true),
            Event::LockedHint(false),
            Event::Sleep(false),
            NOT_LOCKED,
        ];
        assert!(run(&mut s, &events).is_empty());
    }

    /// An order open when the sleep begins is not repeated in it, and is checked at the resume;
    /// so is an idle order whose half second had not passed.
    #[test]
    fn a_sleep_holds_an_open_order_until_the_resume() {
        let mut s = off_and_asked();
        assert_eq!(s.handle(Event::Sleep(true)), CLOSED);
        assert!(s.handle(NOT_LOCKED).is_empty());
        assert_eq!(s.handle(Event::Sleep(false)), [CHECK_NOW]);
        assert_eq!(s.handle(NOT_LOCKED), ask(1));

        let mut s = Sequence::new();
        run(&mut s, &[BLANK, Event::FadeDone]);
        assert_eq!(
            s.handle(Event::Sleep(true)),
            [Action::Cancel(Timer::LockDelay)]
        );
        assert!(s.handle(DUE).is_empty());
        assert_eq!(s.handle(Event::Sleep(false)), [CHECK_NOW]);
        assert_eq!(s.handle(NOT_LOCKED), ask(1));
    }

    #[test]
    fn a_new_logind_is_asked_again_only_for_an_open_order() {
        let hint = Hint::Unlocked;
        let mut s = Sequence::new();
        assert!(s.handle(Event::Logind { hint }).is_empty());
        s.handle(Event::LockSignal);
        assert_eq!(s.handle(Event::Logind { hint }), [CHECK_NOW]);
        assert_eq!(s.handle(NOT_LOCKED), ask(2));
        // One that left during a sleep never tells its end.
        s.handle(Event::Sleep(true));
        assert_eq!(s.handle(Event::Logind { hint }), [CHECK_NOW]);
        let hint = Hint::Locked;
        assert_eq!(s.handle(Event::Logind { hint }), CLOSED);
    }

    /// The third failed check, 2 + 4 + 8 s after the order: one warning and one notice, here
    /// with the outputs off, so the notice comes at the wake.
    #[test]
    fn an_order_not_carried_out_is_told_once_at_the_wake() {
        assert_eq!(
            (1..=TOLD_AT).map(check_after).sum::<Duration>().as_secs(),
            14
        );
        let mut s = off_and_asked();
        assert_eq!(s.handle(NOT_LOCKED), ask(2));
        assert_eq!(s.handle(NOT_LOCKED), ask(3));
        let mut told = ask(4);
        told.push(Action::LogLockFailure);
        assert_eq!(s.handle(NOT_LOCKED), told);
        assert_eq!(s.handle(NOT_LOCKED), ask(5));
        assert_eq!(
            s.handle(Event::Resumed),
            [
                Action::OutputsOn,
                Action::RemoveOverlay,
                Action::Notify(Origin::Idle),
                ARM_LIMIT
            ]
        );
        assert_eq!(s.handle(NOT_LOCKED), ask(6));
    }

    #[test]
    fn an_order_not_carried_out_with_the_outputs_on_is_told_at_once() {
        let person = [Event::LockSignal, NOT_LOCKED, NOT_LOCKED];
        let sleep = [
            Event::Sleep(true),
            Event::Sleep(false),
            NOT_LOCKED,
            NOT_LOCKED,
            NOT_LOCKED,
        ];
        let idle = [
            BLANK,
            Event::FadeDone,
            DUE,
            Event::Resumed,
            NOT_LOCKED,
            NOT_LOCKED,
        ];
        for (origin, events) in [
            (Origin::Person, &person[..]),
            (Origin::Sleep, &sleep),
            (Origin::Idle, &idle),
        ] {
            let mut s = Sequence::new();
            assert!(!run(&mut s, events).contains(&Action::LogLockFailure));
            let mut told = ask(4);
            told.extend([Action::LogLockFailure, Action::Notify(origin)]);
            assert_eq!(s.handle(NOT_LOCKED), told);
        }
    }

    #[test]
    fn a_notice_due_during_a_fade_waits_for_the_wake() {
        let mut s = Sequence::new();
        run(&mut s, &[Event::LockSignal, NOT_LOCKED, NOT_LOCKED, BLANK]);
        assert_eq!(s.phase(), Phase::Fading);
        let mut told = ask(4);
        told.push(Action::LogLockFailure);
        assert_eq!(s.handle(NOT_LOCKED), told);
        assert_eq!(
            s.handle(Event::Resumed),
            [
                Action::Cancel(Timer::Fade),
                Action::RemoveOverlay,
                Action::Notify(Origin::Person)
            ]
        );
    }

    /// The timers `actions` leave armed, from those armed before.
    fn armed(mut timers: BTreeSet<Timer>, actions: &[Action]) -> BTreeSet<Timer> {
        for action in actions {
            match action {
                Action::Arm { timer, .. } => {
                    timers.insert(*timer);
                }
                Action::Cancel(timer) => {
                    timers.remove(timer);
                }
                _ => {}
            }
        }
        timers
    }

    /// Every state reachable in 12 events, with the timers a caller would have armed. An open
    /// order always has its check armed, or a sleep in progress that ends in one; with the
    /// outputs on and the lock asked for, its limit too. It ends only by the hint, an `Unlock` or
    /// the limit, and the lock is asked for only by an open order outside a sleep.
    #[test]
    fn every_open_order_has_a_check_armed() {
        const DEPTH: usize = 12;
        let hints = [Hint::Locked, Hint::Unlocked];
        let mut events = vec![
            BLANK,
            REDUCED,
            Event::Resumed,
            Event::LockFailed,
            Event::LockSignal,
            Event::UnlockSignal,
            Event::LockedHint(true),
            Event::LockedHint(false),
            Event::Sleep(true),
            Event::Sleep(false),
        ];
        events.extend(hints.map(|hint| Event::Withdrawn { hint }));
        events.extend(hints.map(|hint| Event::Logind { hint }));
        let elapsed = |timer: Timer| match timer {
            Timer::Fade => vec![Event::FadeDone],
            Timer::LockDelay => hints.map(|hint| Event::LockDue { hint }).to_vec(),
            Timer::LockCheck => hints.map(|hint| Event::LockCheckDue { hint }).to_vec(),
            Timer::LockLimit => vec![Event::LockLimit],
        };
        let closes = |event: &Event| {
            matches!(
                event,
                Event::LockedHint(true)
                    | Event::UnlockSignal
                    | Event::LockLimit
                    | Event::Withdrawn { hint: Hint::Locked }
                    | Event::Logind { hint: Hint::Locked }
                    | Event::LockCheckDue { hint: Hint::Locked }
            )
        };

        let start = (Sequence::new(), BTreeSet::new());
        let mut seen = HashSet::from([start.clone()]);
        let mut level = vec![start];
        let mut origins = HashSet::new();
        for _ in 0..DEPTH {
            let mut next = Vec::new();
            for (before, timers) in &level {
                let due = timers
                    .iter()
                    .flat_map(|timer| elapsed(*timer).into_iter().map(|e| (Some(*timer), e)));
                for (timer, event) in events.iter().map(|e| (None, *e)).chain(due) {
                    let mut timers = timers.clone();
                    timers.retain(|t| Some(*t) != timer);
                    let mut s = before.clone();
                    let actions = s.handle(event);
                    let timers = armed(timers, &actions);
                    let at = || format!("{before:?} on {event:?}: {s:?}, {actions:?}, {timers:?}");

                    if let Order::Open { origin, asked, .. } = s.order {
                        origins.insert(origin);
                        assert!(s.sleeping || timers.contains(&Timer::LockCheck), "{}", at());
                        assert!(
                            s.phase == Phase::Off
                                || asked == 0
                                || timers.contains(&Timer::LockLimit),
                            "{}",
                            at()
                        );
                    } else {
                        assert!(!timers.contains(&Timer::LockCheck), "{}", at());
                        assert!(
                            !matches!(before.order, Order::Open { .. }) || closes(&event),
                            "{}",
                            at()
                        );
                    }
                    if asks(&actions) > 0 {
                        assert!(
                            matches!(s.order, Order::Open { .. }) && !s.sleeping,
                            "{}",
                            at()
                        );
                    }
                    if seen.insert((s.clone(), timers.clone())) {
                        next.push((s, timers));
                    }
                }
            }
            level = next;
        }
        assert_eq!(origins.len(), 3, "idle, person and sleep: {origins:?}");
    }
}
