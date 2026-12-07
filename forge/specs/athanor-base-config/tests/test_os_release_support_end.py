"""Unit tests for SUPPORT_END handling in athanor-base-config.spec (ADR-0081, #1662)
(python3 -B -m unittest discover -s forge/specs/athanor-base-config/tests -v).
"""

import re
import subprocess
import tempfile
import unittest
from pathlib import Path

SPEC_DIR = Path(__file__).resolve().parents[1]
SPEC = SPEC_DIR / "athanor-base-config.spec"
SHIPPED_OS_RELEASE = SPEC_DIR / "SOURCES" / "usr" / "lib" / "os-release"


def _support_end_block():
    text = SPEC.read_text()
    match = re.search(r"# BEGIN SUPPORT_END\n(.*?)# END SUPPORT_END", text, re.DOTALL)
    if not match:
        raise AssertionError(f"{SPEC}: missing # BEGIN SUPPORT_END / # END SUPPORT_END block")
    return match.group(1)


class OsReleaseSupportEnd(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.buildroot = Path(tmp.name)
        self.os_release = self.buildroot / "usr" / "lib" / "os-release"
        self.os_release.parent.mkdir(parents=True)
        self.os_release.write_bytes(SHIPPED_OS_RELEASE.read_bytes())

    def run_install_block(self, release_version="", support_end="", release_date=""):
        script = _support_end_block()
        script = (
            script.replace("%{?athanor_release_version}", release_version)
            .replace("%{?athanor_support_end}", support_end)
            .replace("%{?athanor_release_date}", release_date)
            .replace("%{buildroot}", str(self.buildroot))
        )
        return subprocess.run(
            ["/bin/sh", "-e", "-c", script],
            capture_output=True,
            text=True,
            timeout=30,
        )

    def test_shipped_os_release_has_no_support_end(self):
        lines = SHIPPED_OS_RELEASE.read_text().splitlines()
        self.assertFalse(any(line.startswith("SUPPORT_END=") for line in lines))

    def test_pre_1_0_default_leaves_os_release_without_support_end(self):
        r = self.run_install_block()
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.os_release.read_bytes(), SHIPPED_OS_RELEASE.read_bytes())

    def test_explicit_0_x_leaves_os_release_without_support_end(self):
        r = self.run_install_block(release_version="0.10.0")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.os_release.read_bytes(), SHIPPED_OS_RELEASE.read_bytes())

    def test_explicit_0_x_refuses_support_end(self):
        r = self.run_install_block(release_version="0.10.0", support_end="2031-12-31")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("must not set SUPPORT_END", r.stderr)

    def test_1_0_with_explicit_support_end_writes_field(self):
        r = self.run_install_block(release_version="1.0.0", support_end="2031-12-31")
        self.assertEqual(r.returncode, 0, r.stderr)
        lines = self.os_release.read_text().splitlines()
        self.assertIn("SUPPORT_END=2031-12-31", lines)
        self.assertTrue(all("=" in line for line in lines if line.strip()))

    def test_1_0_with_release_date_computes_five_years(self):
        r = self.run_install_block(release_version="1.0.0", release_date="2026-12-31")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("SUPPORT_END=2031-12-31", self.os_release.read_text().splitlines())

    def test_1_0_with_leap_day_release_date_clamps_to_feb_28(self):
        r = self.run_install_block(release_version="1.0.0", release_date="2028-02-29")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("SUPPORT_END=2033-02-28", self.os_release.read_text().splitlines())

    def test_1_0_without_support_end_or_release_date_fails(self):
        r = self.run_install_block(release_version="1.0.0")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("athanor_support_end or athanor_release_date is required", r.stderr)

    def test_invalid_date_fails(self):
        r = self.run_install_block(release_version="1.0.0", support_end="2031-02-30")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("invalid athanor_support_end", r.stderr)


if __name__ == "__main__":
    unittest.main()
