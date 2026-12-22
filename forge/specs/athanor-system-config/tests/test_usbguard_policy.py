"""athanor-usbguard-policy: USBGuard follows the lock (doc_lock_and_prompts.md LP4, LP18 step 10,
#1649) (python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests -v).

The script runs here as a module, against a stub `usbguard` and a fake logind given in place of
connect(). connect() itself, the Gio side, needs the system bus and is not covered here.
"""

import contextlib
import io
import tempfile
import unittest
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path
from unittest import mock

PACKAGE = Path(__file__).resolve().parents[1]
SPEC = PACKAGE / "athanor-system-config.spec"
SCRIPT = PACKAGE / "SOURCES/usr/libexec/athanor-usbguard-policy"
UNIT = PACKAGE / "SOURCES/usr/lib/systemd/system/athanor-usbguard-policy.service"
PRESET = PACKAGE / "SOURCES/usr/lib/systemd/system-preset/80-athanor-system.preset"

SEAT = "/org/freedesktop/login1/seat/seat0"
UNLOCKED = {"Class": "user", "Active": True, "LockedHint": False}
LOCKED = {**UNLOCKED, "LockedHint": True}
GREETER = {**UNLOCKED, "Class": "greeter"}

# The daemon: a value in a file. `ignore-VALUE` takes a value and keeps the old one,
# `refuse-VALUE` fails on it.
STUB = """#!/bin/sh
cd "{work}" || exit 9
echo "$*" >> log
case "$1 $2" in
"set-parameter InsertedDevicePolicy")
    [ ! -e "refuse-$3" ] || exit 1
    [ -e "ignore-$3" ] || echo "$3" > value
    ;;
"get-parameter InsertedDevicePolicy") cat value ;;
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

    def run_main(self, *states):
        """main() while logind goes through `states`, each the properties of seat0's active
        session, None for no session, or an exception for a call that fails. Returns the exit
        status, the parameter after each state, and what was logged."""
        states = list(states)
        seen = []

        def call(path, interface, method, *args):
            with (self.work / "log").open("a") as log:
                log.write(f"read {method}\n")
            state = states[0]
            if isinstance(state, Exception):
                raise state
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

        def wait():
            seen.append(self.value())
            states.pop(0)
            if not states:
                raise Ended

        self.module.connect = lambda: (call, wait)
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            status = self.module.main()
        return status, seen, stderr.getvalue()

    def assert_policy(self, state, expected):
        _, seen, stderr = self.run_main(state)
        self.assertEqual(seen, [expected], stderr)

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

    def test_a_missing_property_blocks(self):
        for name in UNLOCKED:
            with self.subTest(name):
                left = {k: v for k, v in UNLOCKED.items() if k != name}
                self.assert_policy(left, "block")

    def test_a_property_of_another_type_blocks(self):
        for name, value in (("Active", 1), ("LockedHint", 0), ("LockedHint", "")):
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
                "read GetSeat",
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
                self.assertNotIn("read GetSeat", self.log())

    def test_a_block_that_fails_at_the_lock_ends_with_an_error(self):
        def lock_with_a_fault(session):
            if session is LOCKED:
                (self.work / "ignore-block").touch()
            return policy_for(session)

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

    def test_a_usbguard_that_hangs_ends_with_an_error(self):
        stub = self.work / "usbguard"
        stub.write_text("#!/bin/sh\nexec sleep 30\n")
        self.module.TIMEOUT = 0.2
        status, seen, stderr = self.run_main(UNLOCKED)
        self.assertEqual((status, seen), (1, []))
        self.assertIn("TimeoutExpired", stderr)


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
