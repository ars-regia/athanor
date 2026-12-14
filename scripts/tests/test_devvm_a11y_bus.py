"""Unit tests of scripts/devvm/a11y-bus.sh: the saved value survives probes run in subshells and
pipes, a gone bus is told apart by its socket alone, and a live bus that refuses fails the restore
(python3 -B -m unittest discover -s scripts/tests -p test_devvm_a11y_bus.py).

guest_ssh is a stub guest: the property lives in a file, so a subshell sees what the script set.
"""

import os
import pathlib
import subprocess
import tempfile
import unittest

LIB = pathlib.Path(__file__).resolve().parents[1] / "devvm" / "a11y-bus.sh"

PRELUDE = r"""
set -euo pipefail
guest_ssh() {
    case $* in
        # /run/user/UID is 0700: only the bus's owner (sudo -u) sees the socket.
        "sudo -u "*"test ! -S"*) [[ -e $T/gone ]] ;;
        "test ! -S"*) [[ -e $T/gone ]] || [[ -z ${OWNER_IS_SSH_USER:-} ]] ;;
        *get-property*) [[ ! -e $T/get-fails ]] && cat "$T/val" ;;
        *set-property*) [[ ! -e $T/set-fails ]] && echo "b ${*##* b }" > "$T/val" ;;
    esac
}
source "$LIB"
probe() { a11y_on greetd && echo tree; }
"""


class A11yBus(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.t = pathlib.Path(self._tmp.name)
        (self.t / "val").write_text("b false\n")

    def run_script(self, body):
        env = dict(os.environ, T=str(self.t), LIB=str(LIB), TMPDIR=str(self.t))
        return subprocess.run(
            ["bash", "-c", PRELUDE + body],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )

    def value(self):
        return (self.t / "val").read_text().strip()

    def test_probes_in_subshells_and_pipes_restore_the_first_value(self):
        done = self.run_script(
            "probe | cat; x=$(probe); y=$(probe | cat); a11y_on greetd; a11y_restore greetd"
        )
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.value(), "b false")
        self.assertEqual(list(self.t.glob("a11y-bus.*")), [])

    def test_a_value_that_was_true_stays_true(self):
        (self.t / "val").write_text("b true\n")
        done = self.run_script("probe > /dev/null; a11y_restore greetd")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.value(), "b true")

    def test_nothing_saved_is_nothing_to_restore(self):
        done = self.run_script("a11y_restore greetd")
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_gone_bus_socket_is_nothing_to_restore(self):
        (self.t / "gone").touch()
        done = self.run_script("(a11y_on greetd); a11y_restore greetd")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.value(), "b true")

    def test_a_live_bus_of_another_account_is_restored_not_skipped(self):
        done = self.run_script("a11y_on greetd; a11y_restore greetd")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.value(), "b false")

    def test_the_ssh_users_own_live_bus_is_restored(self):
        done = self.run_script("export OWNER_IS_SSH_USER=1; a11y_on; a11y_restore")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.value(), "b false")

    def test_a_value_that_is_no_bool_is_refused_before_it_is_set(self):
        (self.t / "val").write_text("garbage; rm\n")
        done = self.run_script("a11y_on greetd")
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(self.value(), "garbage; rm")

    def test_a_live_bus_that_refuses_fails_the_restore(self):
        done = self.run_script(
            "a11y_on greetd; touch $T/set-fails; a11y_restore greetd"
        )
        self.assertNotEqual(done.returncode, 0)

    def test_a_failing_read_on_a_live_bus_fails_a11y_on(self):
        (self.t / "get-fails").touch()
        done = self.run_script("a11y_on greetd")
        self.assertNotEqual(done.returncode, 0)


if __name__ == "__main__":
    unittest.main()
