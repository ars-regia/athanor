"""Unit tests of start_e2e.py and restart_e2e.py
(python3 -B -m unittest discover -s forge/test/shell/tests -v)."""

import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import gi_stub

gi_stub.install()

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

    def test_a_name_still_owned_at_the_start_ends_the_scene(self):
        def monitor(*_, stdout, **__):
            # The program before let the name go while this one was waited for.
            stdout.write(f"{name} is owned by :1.7\n{name} does not have an owner\n")
            stdout.flush()

        name = "os.athanor.Osd1"
        with (
            tempfile.TemporaryDirectory() as scratch,
            mock.patch.dict(os.environ, XDG_RUNTIME_DIR=scratch),
            mock.patch.object(start_e2e, "Path", lambda p: Path(scratch, Path(p).name)),
            mock.patch.object(start_e2e, "until", lambda holds, _: holds()),
            mock.patch.object(start_e2e.socket, "socket"),
            mock.patch.object(start_e2e.subprocess, "Popen", side_effect=monitor),
            self.assertRaisesRegex(SystemExit, "is owned by"),
        ):
            start_e2e.Start("osd", "athanor-osd.service")

    def test_only_a_program_that_notifies_is_asked_whether_it_did(self):
        for notifies in (True, False):
            start, asked = mock.Mock(notifies=notifies), []
            start.wait.return_value = 1
            start.log.return_value = start_e2e.REFUSED
            with (
                self.subTest(notifies),
                mock.patch.object(start_e2e, "Start", return_value=start),
                mock.patch.object(start_e2e.time, "sleep"),
                mock.patch.object(
                    start_e2e, "expect", lambda what, *_, said=asked: said.append(what)
                ),
            ):
                start_e2e.ungranted("osd")
                self.assertEqual(
                    "osd: it never said that it was ready" in asked, notifies
                )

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
            mock.patch.object(start_e2e.time, "sleep"),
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

    def test_a_name_the_monitor_tells_late_was_owned(self):
        start = mock.Mock()
        start.name = "os.athanor.Osd1"
        start.wait.return_value = 1
        start.has_notified.return_value = start.has_owned.return_value = False
        start.log.return_value = start_e2e.REFUSED
        start.monitor.poll.return_value = None

        def told(_):
            start.has_owned.return_value = True

        failures = []
        with (
            mock.patch.object(start_e2e, "Start", return_value=start),
            mock.patch.object(start_e2e.time, "sleep", told),
            mock.patch.object(
                start_e2e,
                "expect",
                lambda what, holds, *_: holds or failures.append(what),
            ),
        ):
            start_e2e.ungranted("osd")
        self.assertEqual(failures, ["osd: it never owned os.athanor.Osd1"])

    def test_a_program_that_draws_once_it_is_ready_fails(self):
        drew = ["osd: it draws nothing on the screen"]
        for pictures, wanted in (("aaa", []), ("aab", drew), ("aba", drew)):
            failures = []
            with (
                self.subTest(pictures),
                mock.patch.object(start_e2e, "Start") as started,
                mock.patch.object(start_e2e, "picture", side_effect=pictures),
                mock.patch.object(
                    start_e2e, "until", lambda holds, _: holds() or holds()
                ),
                mock.patch.object(start_e2e.time, "sleep"),
                mock.patch.object(
                    start_e2e,
                    "expect",
                    lambda what, holds, *_: holds or failures.append(what),
                ),
            ):
                started.return_value.process.poll.return_value = None
                started.return_value.log.return_value = ""
                start_e2e.granted("osd")
                self.assertEqual(failures, wanted)

    def dock_failures(self, pictures, ends_within_the_second=False):
        """What fails when the screen is `pictures`, a letter each: three for each dock, the
        first of which is drawn."""
        failures = []
        with (
            mock.patch.object(start_e2e, "dock_start") as started,
            mock.patch.object(start_e2e, "dock_layout"),
            mock.patch.object(start_e2e, "picture", side_effect=pictures),
            mock.patch.object(start_e2e, "until", lambda holds, _: holds()),
            mock.patch.object(start_e2e.time, "sleep") as slept,
            mock.patch.object(
                start_e2e,
                "expect",
                lambda what, holds, *_: holds or failures.append(what),
            ),
        ):
            poll = started.return_value.process.poll
            poll.return_value = None
            if ends_within_the_second:
                slept.side_effect = lambda _: setattr(poll, "return_value", 1)
            started.return_value.log.return_value = start_e2e.PROBE
            start_e2e.dock_granted()
        return failures

    def test_a_dock_that_draws_once_it_is_ready_where_there_is_none_fails(self):
        drew = [
            "dock, float preset, dock none: nothing new on the screen",
            "dock, bar preset, dock by the preset: nothing new on the screen",
        ]
        for pictures, wanted in (("aaa", []), ("aab", drew), ("aba", drew)):
            with self.subTest(pictures):
                self.assertEqual(self.dock_failures("abb" + pictures * 2), wanted)

    def test_a_dock_that_is_not_on_the_screen_or_leaves_it_fails(self):
        for pictures in ("aaa", "aba"):
            with self.subTest(pictures):
                self.assertEqual(
                    self.dock_failures(pictures + "aaa" * 2),
                    ["dock, float preset, dock visible: it stays on the screen"],
                )

    def test_a_dock_that_ends_a_moment_after_it_is_ready_fails(self):
        self.assertEqual(
            self.dock_failures("abb" + "aaa" * 2, ends_within_the_second=True),
            [
                "dock, float preset, dock visible: it asked for the probe of its permission and"
                " still runs",
                "dock, float preset, dock none: it asked for the probe of its permission and"
                " still runs",
                "dock, bar preset, dock by the preset: it asked for the probe of its permission"
                " and still runs",
            ],
        )


class CallsWithoutAnOutputTest(unittest.TestCase):
    """The OSD, the fake session and sway, played by `failed`."""

    def failed(self, shown=".get_layer_surface(", session_ended=None, twice=False):
        """What fails when the OSD writes `shown` at the output connected later, the fake session
        ended with `session_ended`, and with `twice` a second power-off comes right after the first."""
        failures, log = [], ["started"]
        with tempfile.TemporaryDirectory() as scratch:
            heard = Path(scratch, "start-e2e-session.log")

            def hear(*lines):
                with heard.open("a", encoding="utf-8") as out:
                    out.writelines(json.dumps(line) + "\n" for line in lines)

            def session_starts(*_, **__):
                hear([0, "ready", None], [0, "AttachPrompt", None])
                return session

            def asked(_):
                if session.stdin.write.call_count == 1:
                    hear(
                        [0, "asked AskPowerOff", None],
                        [0, "AskPowerOff", []],
                        [0, "ConfirmHeadset", []],
                        [0, "Ask", [False]],
                        [start_e2e.COUNTDOWN, "PowerOff", None],
                    )

            def read_log():
                powered_off = '"PowerOff"' in heard.read_text(encoding="utf-8")
                if twice and powered_off and len(log) == 1:
                    log.append("")
                    hear([start_e2e.COUNTDOWN, "PowerOff", None])
                return "".join(log)

            session = mock.Mock()
            session.stdin.write.side_effect = asked
            session.poll.return_value = session_ended
            start = mock.Mock()
            start.log.side_effect = read_log
            start.process.poll.return_value = None
            with (
                mock.patch.object(
                    start_e2e, "Path", lambda p: Path(scratch, Path(p).name)
                ),
                mock.patch.object(start_e2e, "until", lambda holds, _: holds()),
                mock.patch.object(start_e2e, "outputs", return_value=[]),
                mock.patch.object(
                    start_e2e, "sway", side_effect=lambda *_: log.append(shown)
                ),
                mock.patch.object(start_e2e, "Start", return_value=start),
                mock.patch.object(start_e2e.subprocess, "Popen", session_starts),
                mock.patch.object(
                    start_e2e,
                    "expect",
                    lambda what, holds, *_: holds or failures.append(what),
                ),
            ):
                start_e2e.calls_without_an_output("wayland-1")
        return failures

    def test_what_is_not_observed_fails(self):
        dialog = ["osd: an output connected later opens no dialog for the old calls"]
        countdown = ["osd: nor does it start their countdown"]
        opened = ".get_layer_surface( .set_keyboard_interactivity(1)"
        for case, played, wanted in (
            ("as it should be", {}, []),
            ("a dialog opens", {"shown": opened}, dialog),
            ("the OSD never saw the output", {"shown": ""}, dialog),
            ("nobody is left to write", {"session_ended": 1}, countdown),
            ("a second power-off at once", {"twice": True}, countdown),
        ):
            with self.subTest(case):
                self.assertEqual(self.failed(**played), wanted)


class EndsByItselfTest(unittest.TestCase):
    def test_a_program_that_stopped_before_its_signal_fails(self):
        with (
            mock.patch.multiple(
                restart_e2e,
                fresh=lambda _: 0,
                show=lambda _: {"MainPID": "0"},
                report=lambda *_: "",
                failures=[],
            ),
            mock.patch.object(restart_e2e.os, "kill") as kill,
            contextlib.redirect_stdout(io.StringIO()),
        ):
            restart_e2e.ends_by_itself("dock")
            self.assertEqual(restart_e2e.failures, ["dock: it runs before its SIGTERM"])
        kill.assert_not_called()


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
            pid = "0" if name == "athanor-dock.service" else "7"
            return {"MainPID": pid, "NRestarts": "1"}

        with (
            mock.patch.multiple(
                restart_e2e,
                fresh=lambda _: 0,
                show=show,
                running=lambda *_: True,
                until=lambda holds, _: holds(),
                report=lambda *_: "",
                COUNTED=(),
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

    def test_a_crash_loop_counter_that_is_not_there_fails(self):
        with (
            tempfile.TemporaryDirectory() as scratch,
            mock.patch.multiple(
                restart_e2e,
                RUNTIME=Path(scratch),
                fresh=lambda _: 0,
                show=lambda _: {"MainPID": "7", "NRestarts": "1"},
                running=lambda *_: True,
                until=lambda holds, _: holds(),
                report=lambda *_: "",
                failures=[],
            ),
            mock.patch.object(restart_e2e.time, "sleep"),
            mock.patch.object(restart_e2e.os, "kill"),
            contextlib.redirect_stdout(io.StringIO()) as said,
        ):
            for program in ("bar", "dock", "control-center", "launcher"):
                record = Path(scratch, f"athanor-{program}", "failures")
                record.parent.mkdir()
                record.write_text("running\n", encoding="utf-8")
            restart_e2e.bus_ends()
            self.assertEqual(
                restart_e2e.failures,
                [
                    "library: the bus ended, and its crash-loop counter is under the reduced state's"
                ],
            )
        # Settings, the wallpaper and a11y keep no counter: nothing is said of one.
        self.assertNotIn("settings: the bus ended, and its crash-loop", said.getvalue())

    def test_a_program_that_starts_over_and_over_fails(self):
        def show(name):
            restarts = "5" if name == "athanor-settings.service" else "1"
            return {"MainPID": "7", "NRestarts": restarts}

        with (
            mock.patch.multiple(
                restart_e2e,
                fresh=lambda _: 0,
                show=show,
                running=lambda *_: True,
                until=lambda holds, _: holds(),
                report=lambda *_: "",
                COUNTED=(),
                failures=[],
            ),
            mock.patch.object(restart_e2e.time, "sleep"),
            mock.patch.object(restart_e2e.os, "kill"),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            restart_e2e.bus_ends()
            self.assertEqual(
                restart_e2e.failures,
                ["settings: the bus ended, and it started again fewer than 5 times"],
            )


if __name__ == "__main__":
    unittest.main()
