"""Unit tests of scripts/devvm/runner-watch.sh (#1774): the dev VM is shut down when a
self-hosted runner turns busy after its start (python3 -B -m unittest discover -s scripts/tests
-t scripts/tests -p test_devvm_runner_watch.py).

The script runs from a copy beside a stub devvm.env. gh answers from a list of lines, one per
call; systemctl answers is-active from a file and logs stop; the QEMU monitor is a real unix
socket served by this test, which records what it receives.
"""

import os
import pathlib
import shutil
import socket
import subprocess
import tempfile
import threading
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "devvm" / "runner-watch.sh"

GH = """#!/bin/bash
n=$(cat "$T/gh.n" 2>/dev/null || echo 0)
echo $((n + 1)) > "$T/gh.n"
line=$(sed -n "$((n + 1))p" "$T/gh.answers")
[[ -n $line ]] || line=0
[[ $line == fail ]] && { echo "HTTP 502" >&2; exit 1; }
[[ $line == empty ]] && exit 0
[[ $line == hang ]] && exec sleep 60
echo "$line"
"""
SYSTEMCTL = """#!/bin/bash
echo "$*" >> "$T/systemctl.log"
case "$*" in
  *is-active*)
    s=$(cat "$T/vm")
    [[ $s == up ]] && { echo active; exit 0; }
    echo "$s"
    exit 3 ;;
  *stop*) echo inactive > "$T/vm" ;;
esac
"""


class RunnerWatch(unittest.TestCase):
    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        here = self.tmp / "devvm"
        here.mkdir()
        shutil.copy(SCRIPT, here / "runner-watch.sh")
        (here / "devvm.env").write_text(f"UNIT=athanor-devvm\nSTATE={self.tmp}\n")
        bin_ = self.tmp / "bin"
        bin_.mkdir()
        for name, body in (("gh", GH), ("systemctl", SYSTEMCTL)):
            (bin_ / name).write_text(body)
            (bin_ / name).chmod(0o755)
        (self.tmp / "vm").write_text("up\n")
        self.env = dict(
            os.environ,
            T=str(self.tmp),
            PATH=f"{bin_}:{os.environ['PATH']}",
            RUNNER_WATCH_INTERVAL="0",
            RUNNER_WATCH_GRACE="3",
        )

    def answers(self, *lines):
        (self.tmp / "gh.answers").write_text("".join(f"{line}\n" for line in lines))

    def monitor(self, shuts_down):
        """Serves monitor.sock once; the guest goes down on system_powerdown if shuts_down."""
        server = socket.socket(socket.AF_UNIX)
        server.bind(str(self.tmp / "monitor.sock"))
        server.listen(1)
        self.addCleanup(server.close)
        got = []

        def serve():
            conn, _ = server.accept()
            with conn:
                got.append(conn.recv(64))
            if shuts_down:
                (self.tmp / "vm").write_text("inactive\n")

        threading.Thread(target=serve, daemon=True).start()
        return got

    def run_watch(self):
        return subprocess.run(
            ["bash", str(self.tmp / "devvm" / "runner-watch.sh")],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=30,
        )

    def stops(self):
        log = self.tmp / "systemctl.log"
        return [line for line in log.read_text().splitlines() if "stop" in line]

    def test_busy_after_start_shuts_the_guest_down(self):
        self.answers(0, 0, 1)
        got = self.monitor(shuts_down=True)
        run = self.run_watch()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(got, [b"system_powerdown\n"])
        self.assertIn("1 self-hosted runner(s) busy", run.stderr)
        self.assertEqual(self.stops(), [])
        self.assertEqual((self.tmp / "gh.n").read_text().strip(), "3")

    def test_a_guest_that_stays_up_is_stopped(self):
        self.answers(2)
        got = self.monitor(shuts_down=False)
        run = self.run_watch()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(got, [b"system_powerdown\n"])
        self.assertIn("still up after 3s", run.stderr)
        self.assertEqual(self.stops(), ["--user stop athanor-devvm"])

    def test_no_monitor_stops_the_unit(self):
        self.answers(1)
        run = self.run_watch()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("monitor did not take the request", run.stderr)
        self.assertEqual(self.stops(), ["--user stop athanor-devvm"])

    def test_three_unreadable_states_in_a_row_shut_the_guest_down(self):
        self.answers("fail", "fail", 0, "fail", "fail", "fail")
        got = self.monitor(shuts_down=True)
        run = self.run_watch()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(got, [b"system_powerdown\n"])
        self.assertIn("(2 of 3)", run.stderr)
        self.assertIn("could not be read three times in a row", run.stderr)
        self.assertEqual((self.tmp / "gh.n").read_text().strip(), "6")

    def test_an_empty_answer_counts_as_unread(self):
        self.answers("empty", "null", "empty")
        got = self.monitor(shuts_down=True)
        run = self.run_watch()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(got, [b"system_powerdown\n"])
        self.assertIn("could not be read three times in a row", run.stderr)

    def test_a_hung_read_counts_as_unread(self):
        self.answers("hang", "hang", "hang")
        (self.tmp / "bin" / "timeout").write_text(
            '#!/bin/bash\nshift\n"$@" &\nsleep 0.2\nkill $!\nexit 124\n'
        )
        (self.tmp / "bin" / "timeout").chmod(0o755)
        got = self.monitor(shuts_down=True)
        run = self.run_watch()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(got, [b"system_powerdown\n"])
        self.assertIn("could not be read three times in a row", run.stderr)

    def test_an_unknown_unit_state_fails_the_watch(self):
        (self.tmp / "vm").write_text("unknown\n")
        run = self.run_watch()
        self.assertEqual(run.returncode, 1, run.stderr)
        self.assertIn("may be running unwatched", run.stderr)

    def test_idle_runners_leave_the_guest_alone(self):
        self.answers(0, 0)
        (self.tmp / "bin" / "gh").write_text(
            GH.replace(
                'echo "$line"',
                'echo "$line"; [[ $n -lt 1 ]] || echo inactive > "$T/vm"',
            )
        )
        run = self.run_watch()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(self.stops(), [])
        self.assertNotIn("shutting", run.stderr)
        self.assertIn("athanor-devvm is inactive; the watch ends", run.stderr)
        self.assertEqual((self.tmp / "gh.n").read_text().strip(), "2")


if __name__ == "__main__":
    unittest.main()
