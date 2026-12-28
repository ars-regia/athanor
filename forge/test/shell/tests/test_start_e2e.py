"""Unit tests of what start_e2e.py and restart_e2e.py do when the bus tells them nothing
(python3 -B -m unittest discover -s forge/test/shell/tests -v)."""

import contextlib
import io
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import start_e2e  # noqa: E402

with mock.patch.dict(os.environ, XDG_RUNTIME_DIR="/run/user/0"):
    import restart_e2e  # noqa: E402


class StartTest(unittest.TestCase):
    def test_a_monitor_that_writes_nothing_ends_the_scene(self):
        with (
            tempfile.TemporaryDirectory() as scratch,
            mock.patch.dict(os.environ, XDG_RUNTIME_DIR=scratch),
            mock.patch.object(start_e2e, "Path", lambda p: Path(scratch, Path(p).name)),
            mock.patch.object(start_e2e, "until", lambda holds, _: holds()),
            mock.patch.object(start_e2e.socket, "socket"),
            mock.patch.object(start_e2e.subprocess, "Popen") as started,
            self.assertRaisesRegex(SystemExit, "does not follow os.athanor.Osd1"),
        ):
            start_e2e.Start("osd", "rig-osd-ungranted.service")
        started.assert_called_once()

    def test_a_monitor_that_died_did_not_see_that_the_name_was_never_owned(self):
        start = mock.Mock()
        start.name = "os.athanor.Osd1"
        start.wait.return_value = 1
        start.has_notified.return_value = start.has_owned.return_value = False
        start.log.return_value = start_e2e.REFUSED
        start.monitor.poll.return_value = -9
        failures = []
        with (
            mock.patch.object(start_e2e, "Start", return_value=start),
            mock.patch.object(
                start_e2e,
                "expect",
                lambda what, holds, *_: holds or failures.append(what),
            ),
        ):
            start_e2e.ungranted("osd")
            self.assertEqual(failures, ["osd: it never owned os.athanor.Osd1"])
            start.monitor.poll.return_value = None
            failures.clear()
            start_e2e.ungranted("osd")
            self.assertEqual(failures, [])


class BusEndsTest(unittest.TestCase):
    def test_a_bus_that_does_not_run_fails_and_no_process_is_killed(self):
        with (
            mock.patch.multiple(
                restart_e2e,
                fresh=lambda _: 0,
                show=lambda _: {"MainPID": "0"},
                running=lambda *_: False,
                until=lambda holds, _: holds(),
                report=lambda *_: "",
                counted=lambda _: 0,
                failures=[],
            ),
            mock.patch.object(restart_e2e.time, "sleep"),
            mock.patch.object(restart_e2e.os, "kill") as kill,
            contextlib.redirect_stdout(io.StringIO()),
        ):
            restart_e2e.bus_ends()
            self.assertEqual(
                restart_e2e.failures, ["the session bus runs before it is ended"]
            )
        kill.assert_not_called()

    def test_a_program_that_stopped_before_the_bus_ended_fails(self):
        def show(name):
            return {"MainPID": "0" if name == "athanor-dock.service" else "7"}

        with (
            mock.patch.multiple(
                restart_e2e,
                fresh=lambda _: 0,
                show=show,
                running=lambda *_: True,
                until=lambda holds, _: holds(),
                report=lambda *_: "",
                counted=lambda _: 0,
                failures=[],
            ),
            mock.patch.object(restart_e2e.time, "sleep"),
            mock.patch.object(restart_e2e.os, "kill") as kill,
            contextlib.redirect_stdout(io.StringIO()),
        ):
            restart_e2e.bus_ends()
            self.assertEqual(
                restart_e2e.failures, ["dock: it still runs before the bus is ended"]
            )
        kill.assert_called_once_with(7, restart_e2e.signal.SIGKILL)


if __name__ == "__main__":
    unittest.main()
