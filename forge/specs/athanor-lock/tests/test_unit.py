"""The lock's user unit (doc_lock_and_prompts.md, LP15; #1845)
(python3 -B -m unittest discover -s forge/specs/athanor-lock/tests -v).

A variable set in the user manager's environment (`systemctl --user set-environment`) reaches
every unit it starts. The lock's unit unsets those that would change what the trusted surface
shows or how it draws: athanor-i18n's catalog override, which would put a same-uid process's
text on the screen that takes the password, and Sal's renderer switches (LP15).
"""

import unittest
from pathlib import Path

UNIT = (
    Path(__file__).resolve().parents[1] / "athanor-lock-1.0.0/data/athanor-lock.service"
)
UNSET = {"ATHANOR_I18N_CATALOG", "ATHANOR_SAL_RENDERER", "ATHANOR_TOOLKIT_RENDERER"}


def service(text, key):
    """The value of every `key`= line of [Service], comments and other sections aside."""
    values, section = [], None
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("[") and line.endswith("]"):
            section = line
        elif section == "[Service]" and line.startswith(f"{key}="):
            values.append(line.removeprefix(f"{key}="))
    return values


def unset(text):
    """Every name of every UnsetEnvironment= line: systemd accumulates them."""
    return {name for value in service(text, "UnsetEnvironment") for name in value.split()}


class LockUnit(unittest.TestCase):
    def test_the_overrides_of_the_screen_are_unset(self):
        self.assertEqual(UNSET - unset(UNIT.read_text()), set())

    def test_a_lock_that_hangs_is_ended_after_a_minute(self):
        """doc_session.md, SN6. The pings are tests/watchdog.rs' to prove."""
        self.assertEqual(service(UNIT.read_text(), "WatchdogSec"), ["60s"])

    def test_the_reader_takes_every_line_of_service_only(self):
        text = (
            "[Unit]\nUnsetEnvironment=A\n[Service]\nUnsetEnvironment=B C\n"
            "# UnsetEnvironment=D\nUnsetEnvironment=E\n"
        )
        self.assertEqual(unset(text), {"B", "C", "E"})


if __name__ == "__main__":
    unittest.main()
