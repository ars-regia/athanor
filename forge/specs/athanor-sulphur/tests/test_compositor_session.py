"""athanor-sulphur-session: the session on the own compositor, and its hand-off of the
sign-in to cosmic-comp's session (doc_session.md revision 4, SN14 and SN15), or, once that
session has left the image, to the recovery console (SN17)
(python3 -B -m unittest discover -s forge/specs/athanor-sulphur/tests -v).

systemctl, systemd-cat, loginctl, busctl, gsettings, the compositor, the USBGuard hook,
athanor-session and the recovery console are stand-ins that record their arguments; the script's absolute paths are
rewritten to them. The reader of the import list and the list are the real ones, from
athanor-system-config. Since LP18 step 3 the script supervises nothing: the lock is a guard
unit of the session (doc_session.md, SN9).
"""

import re
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

SPECS = Path(__file__).resolve().parents[2]
SCRIPT = (
    SPECS
    / "athanor-sulphur/athanor-sulphur-1.0.0/data/athanor-sulphur-session"
)
READER = "/usr/libexec/athanor/session-import-names"
ENVIRONMENT = "/usr/libexec/athanor/session-environment"
IMPORT_LIST = "/usr/share/athanor-system-config/session-import"
CONSOLE = "/usr/libexec/athanor-recovery/session-console"
CONFIG_SOURCES = SPECS / "athanor-system-config/SOURCES"
# SN2's list, read as the reader reads it, for the shipped file has neither blanks nor CRLF.
NAMES = [
    line
    for line in (CONFIG_SOURCES / IMPORT_LIST.lstrip("/")).read_text().splitlines()
    if line and not line.startswith("#")
]
# What this session alone sets in the user manager (SN15, step 5).
OWN = [
    "ATHANOR_OWN_COMPOSITOR",
    "XKB_DEFAULT_LAYOUT",
    "XKB_DEFAULT_VARIANT",
    "XKB_DEFAULT_OPTIONS",
]
# What the session's end runs: the gate's own ExecStop= (SN2, SN15 step 3 (d)), then OWN.
GATE = (
    SPECS
    / "athanor-system-services/SOURCES/usr/lib/systemd/user/athanor-desktop.service"
).read_text()
UNSET = " ".join(
    [GATE.split("ExecStop=/usr/bin/", 1)[1].splitlines()[0], *OWN]
)

# systemctl: `start --wait` creates the marker as the unit's ExecStartPost= does when $START
# is "ok", fails at once when it is "fail", and when it is "hold" returns only once the
# compositor has been stopped after step 1's stop.
SYSTEMCTL = """
case "$*" in
    *"stop graphical-session.target athanor-sulphur.service")
        [ ! -e "$W/stop-fails" ] ;;
    *"stop --no-block graphical-session.target") [ ! -e "$W/noblock-fails" ] ;;
    *"stop athanor-sulphur.service") [ ! -e "$W/compositor-stop-fails" ] ;;
    *"start --wait athanor-sulphur.service")
        case $START in
            ok) touch "$W/run/athanor-sulphur-session.started" ;;
            fail) exit 1 ;;
            hold) n=0; until [ "$(grep -c 'stop .*graphical-session.target' "$W/calls")" -ge 2 ] || [ "$n" -ge 100 ]; do sleep 0.1; n=$((n + 1)); done ;;
        esac ;;
    *"show athanor-sulphur.service"*) echo Result=exit-code; echo ExecMainStatus=1 ;;
    *"is-active --quiet graphical-session.target") [ -e "$W/graphical-stays" ] ;;
    *is-active*) exit 3 ;;
    *import-environment*) env > "$W/imported-env" ;;
esac
"""

# systemd-cat: with a command, runs it, as the script's re-exec does; without, journals stdin.
SYSTEMD_CAT = """
while [ $# -gt 0 ]; do
    case $1 in -t|-p) shift 2 ;; *) break ;; esac
done
if [ $# -gt 0 ]; then exec "$@"; fi
cat >> "$W/journal"
"""


class CompositorSession(unittest.TestCase):
    def setUp(self):
        self.work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.work)
        (self.work / "run").mkdir()
        self.bin = self.work / "bin"
        self.bin.mkdir()
        self.stub("systemctl", SYSTEMCTL)
        self.stub("systemd-cat", SYSTEMD_CAT)
        self.stub("loginctl", "echo user")
        self.stub(
            "busctl",
            '[ ! -e "$W/busctl-fails" ] || exit 1\n'
            'case "$*" in *X11Layout) echo \'s "it"\' ;; *) echo \'s ""\' ;; esac',
        )
        self.stub("gsettings", "echo false")
        self.stub("athanor-usbguard-hook", "")
        self.stub("athanor-session", 'echo "$XDG_SESSION_TYPE" > "$W/handed-off"')
        # The signals the console inherits ignored, from its own status.
        self.stub("session-console", 'grep "^SigIgn:" /proc/$$/status > "$W/console-sigign"')
        text = SCRIPT.read_text()
        for path in (READER, ENVIRONMENT, IMPORT_LIST):
            self.assertIn(path, text)
            text = text.replace(path, str(CONFIG_SOURCES / path.lstrip("/")))
        for name in ("athanor-session", "athanor-usbguard-hook"):
            text = text.replace(f"/usr/bin/{name}", str(self.bin / name))
        self.assertIn(CONSOLE, text)
        text = text.replace(CONSOLE, str(self.bin / "session-console"))
        self.text = text
        self.script = self.work / "athanor-sulphur-session"
        self.script.write_text(text)
        self.script.chmod(0o755)

    def stub(self, name, body):
        path = self.bin / name
        path.write_text(
            f'#!/bin/sh\nW="{self.work}"\necho "{name} $*" >> "$W/calls"\n{body}\n'
        )
        path.chmod(0o755)

    def start(self, start="ok", **extra):
        env = {
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "HOME": str(self.work / "home"),
            "XDG_RUNTIME_DIR": str(self.work / "run"),
            "XDG_SESSION_ID": "3",
            "START": start,
            **extra,
        }
        return subprocess.Popen(
            [str(self.script)],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

    def run_session(self, start="ok", **extra):
        process = self.start(start, **extra)
        _, stderr = process.communicate(timeout=30)
        return process.returncode, stderr

    def calls(self):
        return (self.work / "calls").read_text().splitlines()

    def journal(self):
        path = self.work / "journal"
        return path.read_text() if path.exists() else ""

    def handed_off(self):
        return (self.work / "handed-off").exists()

    def assert_handed_off_before_start(self, reason):
        self.assertTrue(self.handed_off())
        self.assertIn(reason, self.journal())
        self.assertNotIn(
            "systemctl --user set-environment ATHANOR_OWN_COMPOSITOR=1", self.calls()
        )
        self.assertFalse(any("start --wait" in c for c in self.calls()))

    def assert_cleaned_up(self):
        # SN15 step 3 (d): the names of the display (SN2), then this session's own.
        self.assertIn(UNSET, self.calls())

    def test_a_session_that_started_ends_with_the_compositor_and_cleans_up(self):
        status, stderr = self.run_session()
        self.assertEqual(status, 0, stderr)
        self.assertFalse(self.handed_off())
        calls = self.calls()
        for call in (
            "systemctl --user set-environment ATHANOR_OWN_COMPOSITOR=1",
            "systemctl --user set-environment XKB_DEFAULT_LAYOUT=it",
            "systemctl --user unset-environment XKB_DEFAULT_VARIANT",
            # SN15 step 5: the import list less the displays the compositor sets.
            " ".join(
                [
                    "systemctl --user import-environment",
                    *(n for n in NAMES if n not in ("WAYLAND_DISPLAY", "DISPLAY")),
                ]
            ),
            "athanor-usbguard-hook unlock",
        ):
            self.assertIn(call, calls)
        start = calls.index("systemctl --user start --wait athanor-sulphur.service")
        first = calls.index(
            "systemctl --user stop graphical-session.target athanor-sulphur.service"
        )
        queued = calls.index(
            "systemctl --user stop --no-block graphical-session.target"
        )
        awaited = calls.index("systemctl --user stop athanor-sulphur.service")
        self.assertLess(first, start, "step 1's stop")
        self.assertLess(start, queued, "the end queues the session's stop")
        self.assertLess(queued, awaited, "then awaits the compositor's")
        self.assert_cleaned_up()

    def test_no_supervisor_runs_and_no_scope_is_stopped(self):
        # SN9 and SN13 step 4, at LP18 step 3: step 1 and the exit handler stop
        # graphical-session.target and the compositor, and no scope; there is no `sup`.
        text = SCRIPT.read_text()
        self.assertNotIn("session-components", text)
        self.assertIsNone(re.search(r"\bsup\b", text))
        status, stderr = self.run_session()
        self.assertEqual(status, 0, stderr)
        calls = self.calls()
        self.assertFalse([c for c in calls if ".scope" in c], calls)
        for stop in (
            "systemctl --user stop graphical-session.target athanor-sulphur.service",
            "systemctl --user stop --no-block graphical-session.target",
            "systemctl --user stop athanor-sulphur.service",
        ):
            self.assertIn(stop, calls)

    def test_the_session_follows_the_import_list(self):
        listing = self.work / "session-import"
        listing.write_bytes(
            b"# c\r\n  # x y\r\n\tWAYLAND_DISPLAY\r\nLANG\r\n\nXDG_CURRENT_DESKTOP\n"
        )
        self.script.write_text(
            self.text.replace(
                str(CONFIG_SOURCES / IMPORT_LIST.lstrip("/")), str(listing)
            )
        )
        status, stderr = self.run_session()
        self.assertEqual(status, 0, stderr)
        calls = self.calls()
        self.assertIn(
            "systemctl --user import-environment LANG XDG_CURRENT_DESKTOP", calls
        )
        self.assertIn(UNSET, calls)

    def test_a_list_of_the_displays_alone_imports_nothing(self):
        listing = self.work / "session-import"
        listing.write_bytes(b"WAYLAND_DISPLAY\nDISPLAY\n")
        self.script.write_text(
            self.text.replace(
                str(CONFIG_SOURCES / IMPORT_LIST.lstrip("/")), str(listing)
            )
        )
        status, stderr = self.run_session()
        self.assertEqual(status, 0, stderr)
        self.assertFalse(any("import-environment" in c for c in self.calls()))
        self.assertTrue(any("start --wait" in c for c in self.calls()))

    def test_a_refused_import_list_starts_nothing_and_hands_nothing_off(self):
        for listing, reason in (
            (b"# only a comment\n", "names no variable"),
            (b"WAYLAND_DISPLAY\n*\n", "not a variable name"),
            (b"A B\n", "more than one word"),
            (None, "cannot read the import list"),
        ):
            with self.subTest(listing=listing):
                path = self.work / "session-import"
                path.unlink(missing_ok=True)
                (self.work / "calls").unlink(missing_ok=True)
                (self.work / "journal").unlink(missing_ok=True)
                if listing is not None:
                    path.write_bytes(listing)
                self.script.write_text(
                    self.text.replace(
                        str(CONFIG_SOURCES / IMPORT_LIST.lstrip("/")), str(path)
                    )
                )
                status, stderr = self.run_session()
                self.assertEqual(status, 1, stderr)
                self.assertIn(reason, stderr + self.journal())
                self.assertIn("the import list cannot be used", self.journal())
                self.assertFalse(self.handed_off())
                # Step 1's cleanup ran; nothing of this session was set or started.
                calls = self.calls()
                self.assertIn(
                    "systemctl --user stop graphical-session.target"
                    " athanor-sulphur.service",
                    calls,
                )
                self.assertFalse(
                    any(
                        word in c
                        for c in calls
                        for word in ("set-environment", "import-environment", "start")
                    )
                )

    def test_the_user_s_language_region_and_cursor_reach_the_import(self):
        self.assertIn("LANG", NAMES)
        self.stub(
            "busctl",
            'case "$*" in\n'
            "    *FindUserById*) echo 'o \"/org/freedesktop/Accounts/User1000\"' ;;\n"
            '    *Languages) echo \'v as 2 "it_IT.UTF-8" "en_US.UTF-8"\' ;;\n'
            "    *X11Layout) echo 's \"it\"' ;;\n"
            "    *) echo 's \"\"' ;;\n"
            "esac",
        )
        self.stub(
            "gsettings",
            'case "$2 $3" in\n'
            "    *screen-magnifier-enabled) echo false ;;\n"
            "    *region) echo \"'de_DE.UTF-8'\" ;;\n"
            "    *cursor-size) echo 32 ;;\n"
            "    *cursor-theme) echo \"'Adwaita'\" ;;\n"
            "esac",
        )
        status, stderr = self.run_session()
        self.assertEqual(status, 0, stderr)
        self.assertFalse(self.handed_off())
        exported = (self.work / "imported-env").read_text().splitlines()
        for line in (
            "LANG=it_IT.UTF-8",
            "LANGUAGE=it_IT.UTF-8:en_US.UTF-8",
            "LC_TIME=de_DE.UTF-8",
            "XCURSOR_SIZE=32",
            "XCURSOR_THEME=Adwaita",
        ):
            self.assertIn(line, exported)

    def test_the_magnifier_and_a_colour_filter_hand_nothing_off(self):
        # They are the compositor's own (doc_accessibility.md AX10, #864): the greeter's
        # magnifier, the key on, a dconf database that cannot be read and cosmic-comp's
        # filter file holding the inversion all start the session here.
        self.stub(
            "gsettings",
            'case "$2 $3" in *screen-magnifier-enabled) echo true ;; *) echo false ;; esac',
        )
        dconf = self.work / "home/.config/dconf"
        dconf.mkdir(parents=True)
        (dconf / "user").write_text("")
        (dconf / "user").chmod(0)
        state = self.work / "home/.local/state/cosmic-comp"
        state.mkdir(parents=True)
        (state / "a11y_screen_filter.ron").write_text("(inverted: true, color_filter: None)")
        status, stderr = self.run_session(ATHANOR_A11Y="screen-reader,magnifier")
        self.assertEqual(status, 0, stderr)
        self.assertFalse(self.handed_off(), self.journal())
        self.assertNotIn("magnifier", self.journal())
        self.assertFalse(any(c.startswith("gsettings") and "magnifier" in c for c in self.calls()))
        self.assertTrue(any("start --wait" in c for c in self.calls()))

    def test_a_session_that_did_not_start_hands_off_after_cleaning_up(self):
        status, stderr = self.run_session(start="fail")
        self.assertEqual(status, 0, stderr)
        self.assertTrue(self.handed_off())
        self.assertIn(
            "the session did not start (systemctl start exited 1;"
            " Result=exit-code ExecMainStatus=1)",
            self.journal(),
        )
        self.assert_cleaned_up()
        # cosmic-comp's session gets the environment the script exported.
        self.assertEqual((self.work / "handed-off").read_text().strip(), "wayland")

    def test_a_keyboard_setting_that_cannot_be_read_hands_off_after_cleaning_up(self):
        (self.work / "busctl-fails").write_text("")
        self.run_session()
        self.assertTrue(self.handed_off())
        self.assertIn(
            "busctl get-property org.freedesktop.locale1 X11Layout failed",
            self.journal(),
        )
        self.assertFalse(any("start --wait" in c for c in self.calls()))
        self.assert_cleaned_up()

    def without_cosmic_comp_s_session(self):
        """The image after #1602: no athanor-session, so a hand-off runs the console."""
        (self.bin / "athanor-session").unlink()

    def console_runs(self):
        return [c for c in self.calls() if c.startswith("session-console")]

    def test_without_cosmic_comp_s_session_each_failure_runs_the_recovery_console(self):
        # SN17: every case of SN14's hand-off, after the exit handler, with the cause logged.
        cases = [
            ("start", "fail", "the session did not start (systemctl start exited 1;"
             " Result=exit-code ExecMainStatus=1)"),
            ("busctl-fails", "ok", "busctl get-property org.freedesktop.locale1 X11Layout failed"),
            ("loginctl", "ok",
             "the session class cannot be read from logind (XDG_SESSION_ID=3)"),
            ("athanor-usbguard-hook", "ok", "athanor-usbguard-hook unlock failed"),
        ]
        for fault, start, cause in cases:
            with self.subTest(fault=fault):
                self.setUp()
                self.without_cosmic_comp_s_session()
                if fault in ("loginctl", "athanor-usbguard-hook"):
                    self.stub(fault, "exit 1")
                elif fault != "start":
                    (self.work / fault).write_text("")
                status, stderr = self.run_session(start=start)
                self.assertEqual(status, 0, stderr)
                self.assertFalse(self.handed_off())
                runs = self.console_runs()
                self.assertEqual(len(runs), 1, self.calls())
                self.assertIn(cause, runs[0])
                self.assertIn(f"{cause}; starting the recovery console", self.journal())
                calls = self.calls()
                self.assertLess(calls.index(UNSET), calls.index(runs[0]))
                # The traps are reset: neither HUP nor TERM reaches the console ignored.
                ignored = int((self.work / "console-sigign").read_text().split()[1], 16)
                self.assertFalse(ignored & (1 << (signal.SIGHUP - 1)))
                self.assertFalse(ignored & (1 << (signal.SIGTERM - 1)))

    def test_without_cosmic_comp_s_session_a_session_that_started_runs_no_console(self):
        self.without_cosmic_comp_s_session()
        status, stderr = self.run_session()
        self.assertEqual(status, 0, stderr)
        self.assertEqual(self.console_runs(), [])

    def test_without_cosmic_comp_s_session_a_failed_step_1_returns_to_the_greeter(self):
        self.without_cosmic_comp_s_session()
        (self.work / "stop-fails").write_text("")
        status, _ = self.run_session()
        self.assertNotEqual(status, 0)
        self.assertEqual(self.console_runs(), [])

    def test_a_failed_cleanup_of_the_previous_session_ends_the_sign_in(self):
        (self.work / "stop-fails").write_text("")
        status, _ = self.run_session()
        self.assertNotEqual(status, 0)
        self.assertFalse(self.handed_off())
        self.assertFalse(any("start --wait" in c for c in self.calls()))

    def test_a_target_still_active_after_the_stop_is_logged_after_10_s(self):
        (self.work / "graphical-stays").write_text("")
        status, stderr = self.run_session()
        self.assertEqual(status, 0, stderr)
        self.assertIn(
            "graphical-session.target is still active 10 s after the session's stop",
            self.journal(),
        )
        calls = self.calls()
        # The bound passed, and the end went on to remove the session's variables.
        self.assertLess(
            calls.index("systemctl --user stop athanor-sulphur.service"),
            max(i for i, c in enumerate(calls) if "unset-environment" in c),
        )
        self.assertFalse(self.handed_off())

    def test_a_target_stop_that_is_not_queued_is_logged_and_the_end_goes_on(self):
        self.assert_a_failed_stop_is_logged_and_the_end_goes_on(
            "noblock-fails", "the stop was not queued"
        )

    def test_a_stop_of_the_compositor_that_fails_is_logged_and_the_end_goes_on(self):
        self.assert_a_failed_stop_is_logged_and_the_end_goes_on(
            "compositor-stop-fails", "the session's units did not stop"
        )

    def assert_a_failed_stop_is_logged_and_the_end_goes_on(self, marker, message):
        # SN15 step 3 (c): each failure is logged under err, and the wait and (d) still run.
        (self.work / marker).write_text("")
        status, stderr = self.run_session()
        self.assertEqual(status, 0, stderr)
        self.assertIn(message, self.journal())
        self.assertFalse(self.handed_off())
        self.assert_cleaned_up()

    def test_a_hangup_while_the_compositor_runs_ends_the_session_without_a_hand_off(
        self,
    ):
        process = self.start(start="hold")
        deadline = time.monotonic() + 10
        while not any("start --wait" in c for c in self.calls_so_far()):
            self.assertLess(time.monotonic(), deadline, "the compositor never started")
            time.sleep(0.05)
        process.send_signal(signal.SIGHUP)
        _, stderr = process.communicate(timeout=30)
        self.assertEqual(process.returncode, 129, stderr)
        self.assertFalse(self.handed_off())
        self.assert_cleaned_up()

    def calls_so_far(self):
        path = self.work / "calls"
        return path.read_text().splitlines() if path.exists() else []


if __name__ == "__main__":
    unittest.main()
