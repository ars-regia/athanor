"""athanor-usbguard-policy: USBGuard follows the lock (doc_lock_and_prompts.md LP4, LP18 step 10,
#1649) (python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests -v).

The script runs here as a module, against a stub `usbguard` and a fake logind given in place of
connect(). connect() needs the system bus: only its wait() is covered, over a fake GLib.
"""

import contextlib
import io
import tempfile
import unittest
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

PACKAGE = Path(__file__).resolve().parents[1]
SPEC = PACKAGE / "athanor-system-config.spec"
SCRIPT = PACKAGE / "SOURCES/usr/libexec/athanor-usbguard-policy"
UNIT = PACKAGE / "SOURCES/usr/lib/systemd/system/athanor-usbguard-policy.service"
PRESET = PACKAGE / "SOURCES/usr/lib/systemd/system-preset/80-athanor-system.preset"

SEAT = "/org/freedesktop/login1/seat/seat0"
LOGIND = "/org/freedesktop/systemd1/unit/systemd_2dlogind_2eservice"
DAEMON = "/org/freedesktop/systemd1/unit/usbguard_2eservice"
STARTED = 1000  # logind's start; the sessions below are created after it
UNLOCKED = {
    "Id": "3",
    "Class": "user",
    "State": "active",
    "Active": True,
    "LockedHint": False,
    "TimestampMonotonic": 2000,
}
LOCKED = {**UNLOCKED, "LockedHint": True}
GREETER = {**UNLOCKED, "Class": "greeter"}


def device(port, interfaces, name="Device", serial="", digest="aaaa="):
    """A device as `usbguard list-devices` prints it, without its number and target."""
    return (
        f'id 1234:5678 serial "{serial}" name "{name}" hash "{digest}" parent-hash "pppp=" '
        f'via-port "{port}" with-interface {interfaces} with-connect-type "hotplug"'
    )


KEYBOARD = device("1-2", "{ 03:01:01 03:00:00 }")
MOUSE = device("1-3", "03:01:02", name="Mouse")
STICK = device("1-4", "08:06:50", name="Stick")
# A monitor with two hubs, the keyboard behind both.
OUTER = device("3-1", "09:00:00", name="Outer hub")
INNER = device("3-1.2", "{ 09:00:01 09:00:02 }", name="Inner hub")
BEHIND = device("3-1.2.4", "03:01:01", name="Keyboard of the monitor")

# The daemon: a value in a file, and the connected devices in another. `ignore-VALUE` takes a
# value and keeps the old one, `refuse-VALUE` fails on it; `refuse-allow` fails an allow-device.
STUB = """#!/bin/sh
cd "{work}" || exit 9
echo "$*" >> log
case "$1 $2" in
"set-parameter InsertedDevicePolicy")
    [ ! -e "refuse-$3" ] || exit 1
    [ -e "ignore-$3" ] || echo "$3" > value
    ;;
"get-parameter InsertedDevicePolicy") cat value ;;
"list-devices ") cat devices ;;
"allow-device "*)
    [ ! -e refuse-allow ] || exit 1
    [ ! -e hang-allow ] || exec sleep 30
    sed -i "s/^$2: block /$2: allow /" devices
    ;;
*) exit 8 ;;
esac
"""


def load():
    loader = SourceFileLoader("athanor_usbguard_policy", str(SCRIPT))
    module = module_from_spec(spec_from_loader(loader.name, loader))
    loader.exec_module(module)
    return module


class Ended(Exception):
    """The test has no further state for logind."""


class Policy(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.work = Path(work.name)
        stub = self.work / "usbguard"
        stub.write_text(STUB.format(work=self.work))
        stub.chmod(0o755)
        self.value("apply-policy")
        self.plug()
        self.daemon = STARTED
        self.module = load()
        self.module.USBGUARD = str(stub)

    def value(self, new=None):
        path = self.work / "value"
        if new is not None:
            path.write_text(new + "\n")
        return path.read_text().strip()

    def log(self):
        path = self.work / "log"
        return path.read_text().splitlines() if path.exists() else []

    def plug(self, *devices):
        """The devices now connected, each a number, a target and a rule."""
        lines = [f"{number}: {target} {rule}\n" for number, target, rule in devices]
        (self.work / "devices").write_text("".join(lines))

    def replug(self, *steps):
        """main() through `steps`, each a state of run_main() and the devices then connected.
        Returns the numbers of the devices that were allowed."""
        devices = [plugged for _, plugged in steps]
        self.plug(*devices[0])
        after = iter(devices[1:])
        _, seen, stderr = self.run_main(
            *(state for state, _ in steps), then=lambda: self.plug(*next(after))
        )
        self.assertEqual(len(seen), len(steps), stderr)
        return [int(line.split()[1]) for line in self.log() if "allow-device" in line]

    def run_main(self, *states, then=lambda: None):
        """main() while logind goes through `states`, each the properties of seat0's active
        session, None for no session, or an exception for a call that fails; or a pair of one
        and logind's start, a list for one start per read. Returns the exit status, the
        parameter after each state, and what was logged. then() runs before every state but the
        first."""
        states = [s if isinstance(s, tuple) else (s, STARTED) for s in states]
        seen = []
        self.opening = []

        def call(name, path, interface, method, *args):
            with (self.work / "log").open("a") as log:
                log.write(f"read {method}\n")
            state, started = states[0]
            if isinstance(state, Exception):
                raise state
            if name == "org.freedesktop.systemd1":
                self.assertIn(path, (LOGIND, DAEMON))
                self.assertEqual(
                    (method, args),
                    (
                        "Get",
                        (
                            "org.freedesktop.systemd1.Service",
                            "ExecMainStartTimestampMonotonic",
                        ),
                    ),
                )
                if path == DAEMON:
                    return (self.daemon,)
                return (started.pop(0) if isinstance(started, list) else started,)
            self.assertEqual(name, "org.freedesktop.login1")
            if method == "GetSeat":
                self.assertEqual(args, ("seat0",))
                return (SEAT,)
            if method == "Get":
                self.assertEqual(
                    (path, args),
                    (SEAT, ("org.freedesktop.login1.Seat", "ActiveSession")),
                )
                return (("", "/"),) if state is None else (("3", "/session/_33"),)
            self.assertEqual(
                (method, path, args),
                ("GetAll", "/session/_33", ("org.freedesktop.login1.Session",)),
            )
            return (state,)

        def wait(opening):
            seen.append(self.value())
            self.opening.append(opening)
            states.pop(0)
            if not states:
                raise Ended
            then()

        self.module.connect = lambda: (call, wait)
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            status = self.module.main()
        return status, seen, stderr.getvalue()

    def assert_policy(self, state, expected):
        _, seen, stderr = self.run_main(state)
        self.assertEqual(seen, [expected], stderr)

    def assert_policies(self, *steps):
        _, seen, stderr = self.run_main(*(state for state, _ in steps))
        self.assertEqual(seen, [expected for _, expected in steps], stderr)

    def test_an_unlocked_user_session_applies_the_policy(self):
        self.assert_policy(UNLOCKED, "apply-policy")

    def test_the_greeter_blocks(self):
        self.assert_policy(GREETER, "block")

    def test_every_other_class_blocks(self):
        for name in ("lock-screen", "background", "manager", "user-early", "", "User"):
            with self.subTest(name):
                self.assert_policy({**UNLOCKED, "Class": name}, "block")

    def test_a_locked_session_blocks(self):
        self.assert_policy(LOCKED, "block")

    def test_no_session_blocks(self):
        self.assert_policy(None, "block")

    def test_a_session_that_is_no_longer_active_blocks(self):
        self.assert_policy({**UNLOCKED, "Active": False}, "block")

    def test_a_closing_session_blocks(self):
        for state in ("closing", "online", ""):
            with self.subTest(state):
                self.assert_policy({**UNLOCKED, "State": state}, "block")

    def test_an_opening_session_blocks_and_is_read_again_without_a_signal(self):
        self.assert_policies(
            ({**UNLOCKED, "State": "opening"}, "block"), (UNLOCKED, "apply-policy")
        )
        self.assertEqual(self.opening, [True, False])

    def test_an_unlocked_session_older_than_logind_blocks(self):
        # Also what a script restarted after logind reads: it has seen no lock.
        self.assert_policy((UNLOCKED, 3000), "block")

    def test_a_logind_restart_at_the_lock_blocks_until_the_next_lock_and_unlock(self):
        self.assert_policies(
            (LOCKED, "block"),
            ((UNLOCKED, 3000), "block"),
            ((LOCKED, 3000), "block"),
            ((UNLOCKED, 3000), "apply-policy"),
            ((UNLOCKED, 4000), "block"),
        )

    def test_a_lock_counts_for_its_own_session_only(self):
        other = {"Id": "5", "TimestampMonotonic": 2500}
        self.assert_policies(
            ((LOCKED, 3000), "block"),
            (({**UNLOCKED, **other}, 3000), "block"),
            ((UNLOCKED, 3000), "apply-policy"),
        )

    def test_a_logind_restart_during_the_read_blocks(self):
        self.assert_policy((UNLOCKED, [STARTED, 1500]), "block")

    def test_a_start_of_logind_that_is_not_a_time_blocks(self):
        for started in (0, None, "", True, -1):
            with self.subTest(started):
                self.assert_policy((UNLOCKED, started), "block")

    def test_a_missing_property_blocks(self):
        for name in UNLOCKED:
            with self.subTest(name):
                left = {k: v for k, v in UNLOCKED.items() if k != name}
                self.assert_policy(left, "block")

    def test_a_property_of_another_type_blocks(self):
        for name, value in (
            ("Active", 1),
            ("LockedHint", 0),
            ("LockedHint", ""),
            ("TimestampMonotonic", 0),
            ("TimestampMonotonic", "2000"),
            ("Id", ""),
        ):
            with self.subTest(name, value=value):
                self.assert_policy({**UNLOCKED, name: value}, "block")

    def test_lock_then_unlock(self):
        _, seen, stderr = self.run_main(UNLOCKED, LOCKED, UNLOCKED)
        self.assertEqual(seen, ["apply-policy", "block", "apply-policy"], stderr)

    def test_a_seat_switch_blocks_until_the_user_is_back(self):
        _, seen, stderr = self.run_main(UNLOCKED, GREETER, None, UNLOCKED)
        self.assertEqual(
            seen, ["apply-policy", "block", "block", "apply-policy"], stderr
        )

    def test_block_is_set_and_read_back_before_the_first_read(self):
        self.run_main(UNLOCKED)
        self.assertEqual(
            self.log()[:3],
            [
                "set-parameter InsertedDevicePolicy block",
                "get-parameter InsertedDevicePolicy",
                "read Get",
            ],
        )

    def test_block_is_set_before_the_bus_is_reached(self):
        def connect():
            self.assertEqual(self.value(), "block")
            raise ImportError("no gi")

        self.module.connect = connect
        with contextlib.redirect_stderr(io.StringIO()) as stderr:
            self.assertEqual(self.module.main(), 1)
        self.assertIn("no gi", stderr.getvalue())

    def test_a_logind_error_blocks_and_ends_with_an_error(self):
        status, seen, stderr = self.run_main(UNLOCKED, OSError("no reply"))
        self.assertEqual((status, seen), (1, ["apply-policy"]))
        self.assertEqual(self.value(), "block")
        self.assertIn("no reply", stderr)

    def test_a_failed_command_is_an_error_even_when_the_value_reads_right(self):
        self.value("block")
        (self.work / "refuse-block").touch()
        status, seen, _ = self.run_main(UNLOCKED)
        self.assertEqual((status, seen), (1, []))

    def test_a_block_that_fails_ends_with_an_error_and_reads_nothing(self):
        for fault in ("refuse-block", "ignore-block"):
            with self.subTest(fault):
                (self.work / "log").unlink(missing_ok=True)
                (self.work / fault).touch()
                status, seen, stderr = self.run_main(UNLOCKED)
                (self.work / fault).unlink()
                self.assertEqual((status, seen), (1, []))
                self.assertIn("block is not set", stderr)
                self.assertNotIn("read", " ".join(self.log()))

    def test_a_block_that_fails_at_the_lock_ends_with_an_error(self):
        def lock_with_a_fault(session, *args):
            if session is LOCKED:
                (self.work / "ignore-block").touch()
            return policy_for(session, *args)

        policy_for = self.module.policy_for
        with mock.patch.object(self.module, "policy_for", lock_with_a_fault):
            status, seen, stderr = self.run_main(UNLOCKED, LOCKED, UNLOCKED)
        self.assertEqual((status, seen), (1, ["apply-policy"]))
        self.assertIn("block is not set", stderr)

    def test_an_apply_policy_that_fails_blocks_and_ends_with_an_error(self):
        for fault in ("refuse-apply-policy", "ignore-apply-policy"):
            with self.subTest(fault):
                (self.work / fault).touch()
                status, seen, _ = self.run_main(UNLOCKED)
                (self.work / fault).unlink()
                self.assertEqual((status, seen, self.value()), (1, [], "block"))
                self.assertEqual(
                    self.log()[-2:],
                    [
                        "set-parameter InsertedDevicePolicy block",
                        "get-parameter InsertedDevicePolicy",
                    ],
                )

    def test_a_keyboard_that_comes_back_while_locked_is_allowed(self):
        allowed = self.replug(
            (UNLOCKED, [(7, "allow", KEYBOARD)]),
            (LOCKED, [(7, "allow", KEYBOARD)]),
            (LOCKED, []),
            (LOCKED, [(9, "block", KEYBOARD)]),
            (LOCKED, [(9, "allow", KEYBOARD)]),
            (LOCKED, [(12, "block", KEYBOARD)]),
        )
        self.assertEqual(allowed, [9, 12])
        self.assertEqual(self.value(), "block")
        # For this connection only: no permanent decision, no rule.
        self.assertIn("allow-device 9", self.log())
        self.assertNotIn("rule", " ".join(self.log()))

    def test_a_device_that_differs_from_the_keyboard_stays_blocked(self):
        interfaces = "{ 03:01:01 03:00:00 }"
        for what, other in (
            ("port", device("1-5", interfaces)),
            ("name", device("1-2", interfaces, name="Other")),
            ("serial", device("1-2", interfaces, serial="1")),
            ("hash", device("1-2", interfaces, digest="bbbb=")),
            ("interfaces", device("1-2", "{ 03:01:01 08:06:50 }")),
        ):
            with self.subTest(what):
                allowed = self.replug(
                    (UNLOCKED, [(7, "allow", KEYBOARD)]),
                    (LOCKED, [(7, "allow", KEYBOARD)]),
                    (LOCKED, [(9, "block", other)]),
                )
                self.assertEqual(allowed, [])

    def test_a_keyboard_that_was_blocked_at_the_lock_stays_blocked(self):
        allowed = self.replug(
            (UNLOCKED, [(7, "block", KEYBOARD)]),
            (LOCKED, [(7, "block", KEYBOARD)]),
            (LOCKED, [(9, "block", KEYBOARD)]),
        )
        self.assertEqual(allowed, [])

    def test_a_keyboard_allowed_after_the_lock_began_stays_blocked(self):
        allowed = self.replug(
            (UNLOCKED, []),
            (LOCKED, []),
            (LOCKED, [(7, "allow", KEYBOARD)]),
            (LOCKED, [(9, "block", KEYBOARD)]),
        )
        self.assertEqual(allowed, [])

    def test_a_keyboard_that_comes_back_rejected_or_without_a_port_stays_out(self):
        nowhere = KEYBOARD.replace('via-port "1-2" ', "")
        for target, rule in (("reject", KEYBOARD), ("block", nowhere)):
            with self.subTest(target):
                held = [(7, "allow", rule)]
                allowed = self.replug(
                    (UNLOCKED, held), (LOCKED, held), (LOCKED, [(9, target, rule)])
                )
                self.assertEqual(allowed, [])

    def test_a_device_that_is_no_keyboard_stays_blocked(self):
        # The last one writes a keyboard's interface, and a port, in its name.
        forged = device(
            "1-6",
            "03:01:02",
            name='x\\" via-port \\"1-2\\" with-interface 03:01:01 \\"y',
        )
        for rule in (MOUSE, STICK, OUTER, forged):
            with self.subTest(rule):
                allowed = self.replug(
                    (UNLOCKED, [(7, "allow", rule), (8, "allow", KEYBOARD)]),
                    (LOCKED, [(7, "allow", rule), (8, "allow", KEYBOARD)]),
                    (LOCKED, [(9, "block", rule), (8, "allow", KEYBOARD)]),
                )
                self.assertEqual(allowed, [])

    def test_the_hubs_of_a_keyboard_come_back_and_what_else_they_hold_does_not(self):
        beside = device("3-1.3", "03:01:02", name="Mouse of the monitor")
        near = device("3-10", "09:00:00", name="Another hub")
        held = [
            (1, "allow", OUTER),
            (2, "allow", INNER),
            (3, "allow", BEHIND),
            (4, "allow", beside),
            (5, "allow", near),
        ]
        allowed = self.replug(
            (UNLOCKED, held),
            (LOCKED, held),
            (LOCKED, [(11, "block", OUTER), (15, "block", near)]),
            (
                LOCKED,
                [
                    (11, "allow", OUTER),
                    (12, "block", INNER),
                    (14, "block", beside),
                    (15, "block", near),
                ],
            ),
            (LOCKED, [(12, "allow", INNER), (13, "block", BEHIND)]),
        )
        self.assertEqual(allowed, [11, 12, 13])

    def test_the_hubs_of_a_blocked_keyboard_stay_blocked(self):
        held = [(1, "allow", OUTER), (2, "allow", INNER), (3, "block", BEHIND)]
        allowed = self.replug(
            (UNLOCKED, held),
            (LOCKED, held),
            (LOCKED, [(11, "block", OUTER), (12, "block", INNER)]),
        )
        self.assertEqual(allowed, [])

    def test_a_keyboard_that_keeps_coming_back_is_allowed_each_time(self):
        for rules in ([KEYBOARD], [OUTER, INNER, BEHIND]):
            with self.subTest(len(rules)):
                held = [(n, "allow", rule) for n, rule in enumerate(rules, 1)]
                steps, expected = [(UNLOCKED, held), (LOCKED, held)], []
                for turn in (10, 20, 30):
                    back = [(turn + n, rule) for n, _, rule in held]
                    expected += [n for n, _ in back]
                    steps += [
                        (LOCKED, []),
                        (LOCKED, [(n, "block", rule) for n, rule in back]),
                        (LOCKED, [(n, "allow", rule) for n, rule in back]),
                    ]
                (self.work / "log").unlink(missing_ok=True)
                self.assertEqual(self.replug(*steps), expected)

    def test_a_keyboard_blocked_where_it_is_stays_blocked(self):
        for what, held in (("keyboard", [KEYBOARD]), ("hub", [OUTER, INNER, BEHIND])):
            with self.subTest(what):
                rest = [(n, "allow", rule) for n, rule in enumerate(held[1:], 2)]
                (self.work / "log").unlink(missing_ok=True)
                allowed = self.replug(
                    (UNLOCKED, [(1, "allow", held[0]), *rest]),
                    (LOCKED, [(1, "allow", held[0]), *rest]),
                    (LOCKED, [(1, "block", held[0]), *rest]),
                    # Back once, then blocked again by an administrator.
                    (LOCKED, [(9, "block", held[0])]),
                    (LOCKED, [(9, "allow", held[0])]),
                    (LOCKED, [(9, "block", held[0])]),
                )
                self.assertEqual(allowed, [9])

    def test_an_allowance_that_does_not_end_keeps_the_keyboards(self):
        self.module.TIMEOUT = 0.5
        hang = self.work / "hang-allow"
        steps = iter((hang.touch, lambda: None, hang.unlink, lambda: None))
        plugged = iter(
            (
                [(7, "allow", KEYBOARD)],
                [(9, "block", KEYBOARD)],
                [(11, "block", KEYBOARD)],
            )
        )

        def then():
            next(steps)()
            self.plug(*next(plugged))

        self.plug((7, "allow", KEYBOARD))
        _, seen, stderr = self.run_main(UNLOCKED, LOCKED, LOCKED, LOCKED, then=then)
        self.assertEqual(len(seen), 4, stderr)
        allowed = [line for line in self.log() if "allow-device" in line]
        self.assertEqual(allowed, ["allow-device 9", "allow-device 11"])

    def test_a_port_whose_number_only_begins_like_another_is_no_hub_of_it(self):
        stick, keyboard = device("1-1", "08:06:50"), device("1-10", "03:01:01")
        held = [(1, "allow", stick), (2, "allow", keyboard)]
        allowed = self.replug(
            (UNLOCKED, held),
            (LOCKED, held),
            (LOCKED, [(9, "block", stick), (2, "allow", keyboard)]),
        )
        self.assertEqual(allowed, [])

    def test_a_connection_whose_allowance_failed_is_not_tried_again(self):
        refuse = self.work / "refuse-allow"
        steps = iter((refuse.touch, lambda: None, refuse.unlink, lambda: None))
        plugged = iter((7, 9, 9, 11))

        def then():
            next(steps)()
            number = next(plugged)
            self.plug((number, "allow" if number == 7 else "block", KEYBOARD))

        self.plug((7, "allow", KEYBOARD))
        states = (UNLOCKED, LOCKED, LOCKED, LOCKED, LOCKED)
        _, seen, stderr = self.run_main(*states, then=then)
        self.assertEqual(len(seen), 5, stderr)
        self.assertIn("allow-device", stderr)
        allowed = [line for line in self.log() if "allow-device" in line]
        self.assertEqual(allowed, ["allow-device 9", "allow-device 11"])

    def test_a_block_that_comes_after_the_allowance_does_not_last(self):
        # usbguard lists a device before it decides on it: its block can undo ours.
        allowed = self.replug(
            (UNLOCKED, [(7, "allow", KEYBOARD)]),
            (LOCKED, [(7, "allow", KEYBOARD)]),
            (LOCKED, [(9, "block", KEYBOARD)]),
            (LOCKED, [(9, "block", KEYBOARD)]),
            (LOCKED, [(9, "allow", KEYBOARD)]),
        )
        self.assertEqual(allowed, [9, 9])

    def test_the_keyboards_are_forgotten_when_the_lock_is_no_longer_the_same(self):
        unknown = {name: LOCKED[name] for name in LOCKED if name != "LockedHint"}
        for what, between in (
            ("unlock", UNLOCKED),
            ("greeter", GREETER),
            ("no session", None),
            ("seat switch", {**LOCKED, "Active": False, "State": "online"}),
            ("another session", {**LOCKED, "Id": "5"}),
            ("a later session", {**LOCKED, "TimestampMonotonic": 2500}),
            ("logind restarted", (LOCKED, 1500)),
            ("no LockedHint", unknown),
        ):
            # A keyboard connected at a lock that follows an unlock would be listed again.
            again = [] if between is UNLOCKED else [(7, "allow", KEYBOARD)]
            with self.subTest(what):
                allowed = self.replug(
                    (UNLOCKED, [(7, "allow", KEYBOARD)]),
                    (LOCKED, [(7, "allow", KEYBOARD)]),
                    (between, again),
                    (LOCKED, again),
                    (LOCKED, [(9, "block", KEYBOARD)]),
                )
                self.assertEqual(allowed, [])

    def test_a_restart_of_usbguard_forgets_the_keyboards(self):
        self.plug((7, "allow", KEYBOARD))
        steps = iter(range(3))

        def then():
            if next(steps) == 1:
                self.daemon = 5000
                self.plug((3, "block", KEYBOARD))

        self.run_main(UNLOCKED, LOCKED, LOCKED, LOCKED, then=then)
        self.assertNotIn("allow-device 3", self.log())

    def test_a_service_that_starts_while_locked_allows_nothing(self):
        allowed = self.replug(
            (LOCKED, [(7, "allow", KEYBOARD)]), (LOCKED, [(9, "block", KEYBOARD)])
        )
        self.assertEqual(allowed, [])

    def test_the_keyboards_are_listed_after_block_is_set(self):
        self.replug((UNLOCKED, []), (LOCKED, []))
        # Before the two lines of the block that ends main().
        self.assertEqual(
            self.log()[-5:-2],
            [
                "set-parameter InsertedDevicePolicy block",
                "get-parameter InsertedDevicePolicy",
                "list-devices",
            ],
        )

    def test_a_list_that_cannot_be_read_allows_nothing_and_ends_with_an_error(self):
        self.plug((7, "allow", KEYBOARD))

        def then():
            # A name with line breaks: the second line would pass for the keyboard, and the
            # others begin like a device.
            path = self.work / "devices"
            path.write_text(
                f'8: block id 1:2 name "x\n9: block {KEYBOARD}\n3: block "\n'
            )

        states = [UNLOCKED, LOCKED, LOCKED]
        changes = iter((lambda: None, then))
        status, _, stderr = self.run_main(*states, then=lambda: next(changes)())
        self.assertEqual((status, self.value()), (1, "block"))
        self.assertIn("list-devices", stderr)
        self.assertNotIn("allow-device", " ".join(self.log()))

    def test_a_keyboard_that_leaves_before_it_is_allowed_is_allowed_the_next_time(self):
        self.plug((7, "allow", KEYBOARD))
        refuse = self.work / "refuse-allow"

        def leaves():
            self.plug((9, "block", KEYBOARD))
            refuse.touch()

        def returns():
            self.plug((10, "block", KEYBOARD))
            refuse.unlink()

        changes = iter((lambda: None, leaves, returns))
        _, seen, stderr = self.run_main(
            UNLOCKED, LOCKED, LOCKED, LOCKED, then=lambda: next(changes)()
        )
        self.assertEqual(seen, ["apply-policy", "block", "block", "block"], stderr)
        self.assertEqual(self.log()[-3], "allow-device 10")

    def test_a_usbguard_that_hangs_ends_with_an_error(self):
        stub = self.work / "usbguard"
        stub.write_text("#!/bin/sh\nexec sleep 30\n")
        self.module.TIMEOUT = 0.2
        status, seen, stderr = self.run_main(UNLOCKED)
        self.assertEqual((status, seen), (1, []))
        self.assertIn("TimeoutExpired", stderr)


class Wait(unittest.TestCase):
    """wait() over a fake GLib: `flood` signals arrive for ever, or only an attached timer fires."""

    def connect(self, flood):
        self.passes = 0
        self.subscribed = []
        self.signals = []
        self.timers = []

        def iteration(_may_block):
            self.passes += 1
            if self.passes > 10:
                raise AssertionError("wait() does not end")
            for callback in self.subscribed if flood else list(self.timers):
                callback()
            return True

        context = SimpleNamespace(iteration=iteration)

        def timeout_source_new(milliseconds):
            self.assertEqual(milliseconds, 1000)
            source = SimpleNamespace()
            source.set_callback = lambda callback: setattr(source, "fire", callback)
            source.attach = lambda to: self.timers.append(source.fire)
            source.destroy = self.timers.clear
            return source

        def signal_subscribe(*args):
            self.signals.append(args[:5])
            self.subscribed.append(args[-1])

        bus = SimpleNamespace(signal_subscribe=signal_subscribe)
        repository = SimpleNamespace(
            Gio=SimpleNamespace(
                bus_get_sync=lambda *_: bus,
                BusType=SimpleNamespace(SYSTEM=1),
                DBusSignalFlags=SimpleNamespace(NONE=0),
            ),
            GLib=SimpleNamespace(
                MainContext=SimpleNamespace(default=lambda: context),
                timeout_source_new=timeout_source_new,
            ),
        )
        modules = {
            "gi": SimpleNamespace(repository=repository),
            "gi.repository": repository,
        }
        with mock.patch.dict("sys.modules", modules):
            _, wait = load().connect()
        return wait

    def test_a_flood_of_signals_ends_the_wait_after_one_pass(self):
        wait = self.connect(flood=True)
        wait(opening=False)
        self.assertEqual(self.passes, 1)
        wait(opening=False)
        self.assertEqual(self.passes, 2)

    def test_a_signal_during_the_read_ends_the_next_wait_at_once(self):
        wait = self.connect(flood=True)
        self.subscribed[0]()
        wait(opening=False)
        self.assertEqual(self.passes, 0)

    def test_a_device_usbguard_has_decided_on_ends_the_wait(self):
        # Only this signal of usbguard's: one for a parameter would answer our own writes for ever.
        wait = self.connect(flood=False)
        ours = ("org.usbguard1", "org.usbguard.Devices1", "DevicePolicyApplied")
        self.assertEqual(
            [signal for signal in self.signals if signal[0] == ours[0]],
            [(*ours, None, None)],
        )
        self.subscribed[self.signals.index((*ours, None, None))]()
        wait(opening=False)
        self.assertEqual(self.passes, 0)

    def test_an_opening_session_ends_the_wait_without_a_signal(self):
        wait = self.connect(flood=False)
        wait(opening=True)
        self.assertEqual((self.passes, self.timers), (1, []))

    def test_any_other_session_waits_for_a_signal(self):
        wait = self.connect(flood=False)
        with self.assertRaisesRegex(AssertionError, "does not end"):
            wait(opening=False)


class Packaging(unittest.TestCase):
    def test_the_script_and_the_unit_are_packaged_with_what_they_need(self):
        text = SPEC.read_text().partition("\n%changelog")[0]
        header, _, files = text.partition("\n%files\n")
        self.assertIn(
            "%attr(0755,root,root) /usr/libexec/athanor-usbguard-policy",
            files.splitlines(),
        )
        self.assertIn(
            "/usr/lib/systemd/system/athanor-usbguard-policy.service",
            files.splitlines(),
        )
        self.assertIn("python3-gobject-base", header)

    def test_the_preset_enables_the_unit(self):
        lines = PRESET.read_text().splitlines()
        self.assertIn("enable athanor-usbguard-policy.service", lines)

    def test_the_unit_restarts_and_leaves_block_however_the_script_ends(self):
        lines = UNIT.read_text().splitlines()
        for line in (
            "Requires=usbguard.service",
            "StartLimitIntervalSec=0",
            "ExecStart=/usr/libexec/athanor-usbguard-policy",
            "ExecStopPost=/usr/bin/usbguard set-parameter InsertedDevicePolicy block",
            "Restart=always",
            "NoNewPrivileges=yes",
            "CapabilityBoundingSet=",
            "WantedBy=usbguard.service",
        ):
            self.assertIn(line, lines)


if __name__ == "__main__":
    unittest.main()
