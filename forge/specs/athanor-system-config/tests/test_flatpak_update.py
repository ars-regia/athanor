"""SW15: the Flatpak update script and the user timer's units
(python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests)."""

import configparser
import os
import re
import shutil
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

SOURCES = Path(__file__).resolve().parents[1] / "SOURCES/usr"
SCRIPT = SOURCES / "libexec/athanor-flatpak-update"
USER_DIR = SOURCES / "lib/systemd/user"
SPEC = Path(__file__).resolve().parents[1] / "athanor-system-config.spec"


def unit(path):
    parser = configparser.ConfigParser(strict=False, interpolation=None)
    parser.optionxform = str
    parser.read(path, encoding="utf-8")
    return parser


def run(*args, metered):
    """Run the script with stub busctl and flatpak; (returncode, stdout, flatpak's argv or None)."""
    with tempfile.TemporaryDirectory() as tmp:
        bin_dir = Path(tmp)
        calls = bin_dir / "calls"
        busctl = f'echo "u {metered}"' if metered is not None else "exit 1"
        flatpak_status = 3 if metered == "fail" else 0
        if metered == "fail":
            busctl = 'echo "u 0"'
        for name, body in (
            ("busctl", busctl),
            ("flatpak", f'echo "$@" > {calls}; exit {flatpak_status}'),
        ):
            stub = bin_dir / name
            stub.write_text(f"#!/bin/sh\n{body}\n")
            stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
        env = dict(os.environ, PATH=f"{bin_dir}:{os.environ['PATH']}")
        done = subprocess.run(
            ["/usr/bin/bash", str(SCRIPT), *args],
            capture_output=True, text=True, env=env, check=False,
        )
        argv = calls.read_text().strip() if calls.exists() else None
        return done.returncode, done.stdout, argv


class Script(unittest.TestCase):
    def test_a_metered_connection_skips_the_run(self):
        for value in ("1", "3"):
            with self.subTest(value):
                code, out, argv = run("--user", metered=value)
                self.assertEqual((code, argv), (0, None))
                self.assertIn("<5>", out)

    def test_an_unmetered_connection_updates_the_scope(self):
        for value in ("0", "2"):
            with self.subTest(value):
                code, _, argv = run("--user", metered=value)
                self.assertEqual(code, 0)
                self.assertEqual(argv, "update --user --noninteractive --assumeyes")

    def test_networkmanager_not_answering_updates_anyway(self):
        code, out, argv = run("--user", metered=None)
        self.assertEqual(code, 0)
        self.assertIn("<4>", out)
        self.assertEqual(argv, "update --user --noninteractive --assumeyes")

    def test_a_failing_flatpak_fails_the_run(self):
        code, _, _ = run("--user", metered="fail")
        self.assertEqual(code, 3)

    def test_the_default_and_system_scope_are_the_system_installation(self):
        for args in ((), ("--system",)):
            with self.subTest(args):
                _, _, argv = run(*args, metered="0")
                self.assertEqual(argv, "update --system --noninteractive --assumeyes")

    def test_an_unknown_argument_exits_2_without_flatpak(self):
        code, _, argv = run("--bogus", metered="0")
        self.assertEqual((code, argv), (2, None))


class Units(unittest.TestCase):
    def test_the_timer(self):
        parsed = unit(USER_DIR / "athanor-flatpak-update-user.timer")
        self.assertEqual(parsed["Timer"]["OnCalendar"], "daily")
        self.assertEqual(parsed["Timer"]["Persistent"], "yes")
        self.assertEqual(parsed["Timer"]["RandomizedDelaySec"], "1h")
        self.assertEqual(parsed["Install"]["WantedBy"], "timers.target")

    def test_the_service(self):
        parsed = unit(USER_DIR / "athanor-flatpak-update-user.service")
        self.assertNotIn("Install", parsed)
        service = parsed["Service"]
        self.assertEqual(service["Type"], "oneshot")
        self.assertEqual(
            service["ExecStart"], "/usr/libexec/athanor-flatpak-update --user"
        )
        self.assertIn("TimeoutStartSec", service)
        self.assertEqual(service["NoNewPrivileges"], "yes")

    def test_the_service_sets_only_keys_that_need_no_namespace(self):
        allowed = {
            "Type", "ExecStart", "TimeoutStartSec", "NoNewPrivileges",
            "SystemCallFilter", "SystemCallErrorNumber", "SystemCallArchitectures",
            "RestrictAddressFamilies", "LockPersonality", "RestrictRealtime",
            "RestrictSUIDSGID", "Environment", "UMask", "KeyringMode",
        }
        parsed = unit(USER_DIR / "athanor-flatpak-update-user.service")
        self.assertEqual(set(parsed["Service"]) - allowed, set())

    def test_the_preset_enables_the_timer_and_the_spec_ships_the_files(self):
        preset = USER_DIR.parent / "user-preset/80-athanor-system-config.preset"
        lines = [
            line for line in preset.read_text("utf-8").splitlines()
            if line and not line.startswith("#")
        ]
        self.assertEqual(lines, ["enable athanor-flatpak-update-user.timer"])
        spec = SPEC.read_text("utf-8")
        for path in (
            "/usr/lib/systemd/user/athanor-flatpak-update-user.service",
            "/usr/lib/systemd/user/athanor-flatpak-update-user.timer",
            "/usr/lib/systemd/user-preset/80-athanor-system-config.preset",
        ):
            with self.subTest(path):
                self.assertIn(path, spec)

    def test_the_exposure_ceiling_is_7_1(self):
        script = SPEC.parents[3] / "scripts/devvm/flatpak-update-acceptance.sh"
        self.assertIn("\nCEILING=7.1 ", script.read_text("utf-8"))

    @unittest.skipUnless(shutil.which("systemd-analyze"), "systemd-analyze is absent")
    def test_the_offline_exposure_is_under_the_ceiling(self):
        done = subprocess.run(
            ["systemd-analyze", "--user", "security", "--offline=true", "--no-pager",
             str(USER_DIR / "athanor-flatpak-update-user.service")],
            capture_output=True, text=True, check=False,
        )
        match = re.search(r"Overall exposure level for [^:]*: ([0-9.]+)", done.stdout)
        self.assertIsNotNone(match, done.stdout + done.stderr)
        version = subprocess.run(
            ["systemd-analyze", "--version"], capture_output=True, text=True, check=True,
        ).stdout
        major = re.match(r"systemd (\d+)", version)
        self.assertIsNotNone(major, version)
        # The image's systemd (262 and later) holds the VM stage's 7.1. An older analyzer, as on
        # the CI runner, scores the same unit 0.4 higher (maintainer decision, 2026-12-13).
        ceiling = 7.1 if int(major.group(1)) >= 262 else 7.3
        self.assertLessEqual(float(match.group(1)), ceiling)


if __name__ == "__main__":
    unittest.main()
