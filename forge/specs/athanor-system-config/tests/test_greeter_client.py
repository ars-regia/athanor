"""The D-Bus filter of athanor-greeter-client
(python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests -v).

The greeter is the process that reads the password: every name and method its filtered
buses reach is listed here, and a rule added to the launcher without this list changing
fails the test.
"""

import re
import unittest
from pathlib import Path

SCRIPT = (
    Path(__file__).resolve().parents[1] / "SOURCES/usr/libexec/athanor-greeter-client"
)

SYSTEM_BUS = [
    "--call=org.freedesktop.login1=org.freedesktop.login1.Manager.Suspend@/org/freedesktop/login1",
    "--call=org.freedesktop.login1=org.freedesktop.login1.Manager.Reboot@/org/freedesktop/login1",
    "--call=org.freedesktop.login1=org.freedesktop.login1.Manager.PowerOff@/org/freedesktop/login1",
    # The seal's trust state (doc_update_trust.md, UT7): the read method alone, not Apply
    # or GoBack.
    "--call=os.athanor.Update1=os.athanor.Update1.State@/os/athanor/Update1",
]
# The greeter owns no name: Sal reaches AT-SPI through org.a11y.Bus alone.
SESSION_BUS = ["--talk=org.a11y.Bus"]


def code():
    """The wrapper without its comment lines, which name what it no longer binds."""
    return "\n".join(
        line
        for line in SCRIPT.read_text().splitlines()
        if not line.lstrip().startswith("#")
    )


class GreeterClientFilter(unittest.TestCase):
    def test_the_filter_grants_exactly_the_listed_rules(self):
        rules = re.findall(
            r"--(?:call|talk|see|own|broadcast)=[^\s\\]+", SCRIPT.read_text()
        )
        self.assertEqual(rules, SYSTEM_BUS + SESSION_BUS)

    def test_both_buses_are_filtered(self):
        self.assertEqual(SCRIPT.read_text().count("--filter"), 2)

    def test_the_trust_state_is_not_bound_into_the_sandbox(self):
        # The state is read over State(), whose reply the bus attributes to root; a bound
        # file would show root as the overflow uid, which UT7 forbids trusting.
        self.assertNotIn("/run/athanor-update", SCRIPT.read_text())

    def test_no_gpu_node_sysfs_or_udev_database_is_bound(self):
        # Sal draws with vello_cpu into wl_shm buffers and opens no GPU (#1591, P4).
        for path in ("/dev/dri", "/sys", "/run/udev"):
            with self.subTest(path=path):
                # A whole path: /run/dbus/system_bus_socket is not /sys.
                self.assertIsNone(re.search(re.escape(path) + r"\b", code()))
        # Any part of a name: /dev/nvidiactl, /dev/nvidia0, /sys/module/nvidia.
        self.assertNotIn("nvidia", code())

    def test_no_account_picture_is_bound(self):
        # The card draws the account's initial (accounts.rs#initial) and decodes no picture.
        self.assertNotIn("AccountsService", code())


if __name__ == "__main__":
    unittest.main()
