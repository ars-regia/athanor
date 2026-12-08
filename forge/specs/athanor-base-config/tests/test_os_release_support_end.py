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
            .replace("%%", "%")  # as rpmbuild expands the spec
        )
        return subprocess.run(
            ["/bin/sh", "-e", "-c", script],
            capture_output=True,
            text=True,
            timeout=30,
        )

    def test_every_percent_sign_of_the_block_is_a_macro_or_escaped(self):
        # rpmbuild turns %% into % and expands %{...}: a bare % would change the shell's meaning.
        bare = re.sub(r"%%|%\{\??[a-z_]+\}", "", _support_end_block())
        self.assertNotIn("%", bare)

    def test_shipped_os_release_has_no_support_end(self):
        lines = SHIPPED_OS_RELEASE.read_text().splitlines()
        self.assertFalse(any(line.startswith("SUPPORT_END=") for line in lines))

    def unchanged(self, **defines):
        r = self.run_install_block(**defines)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.os_release.read_bytes(), SHIPPED_OS_RELEASE.read_bytes())

    def refused(self, needle, **defines):
        r = self.run_install_block(**defines)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn(needle, r.stderr)

    def written(self, value, **defines):
        r = self.run_install_block(**defines)
        self.assertEqual(r.returncode, 0, r.stderr)
        lines = self.os_release.read_text().splitlines()
        self.assertEqual([line for line in lines if line.startswith("SUPPORT_END=")], [f"SUPPORT_END={value}"])
        self.assertTrue(all("=" in line for line in lines if line.strip()))

    def test_no_version_and_releases_before_1_1_write_nothing(self):
        for version in ("", "0.10.0", "1.0", "1.0.3"):
            with self.subTest(version=version):
                self.unchanged(release_version=version)

    def test_a_date_without_a_version_or_before_1_1_is_refused(self):
        self.refused("starts with release 1.1", release_date="2026-12-31")
        self.refused("starts with release 1.1", support_end="2031-12-31")
        self.refused("starts with release 1.1", release_version="0.10.0", support_end="2031-12-31")
        self.refused("starts with release 1.1", release_version="1.0.0", release_date="2026-12-31")

    def test_1_1_and_later_write_the_given_end(self):
        self.written("2031-12-31", release_version="1.1.0", support_end="2031-12-31")
        self.written("2033-06-30", release_version="2.0", support_end="2033-06-30")

    def test_a_release_date_gives_five_years(self):
        self.written("2031-12-31", release_version="1.1", release_date="2026-12-31")

    def test_a_leap_day_ends_on_28_february(self):
        self.written("2033-02-28", release_version="1.1", release_date="2028-02-29")
        self.written("2037-02-28", release_version="1.1", release_date="2032-02-29")

    def test_1_1_without_a_date_both_dates_or_a_bad_one_is_refused(self):
        self.refused("needs athanor_support_end or athanor_release_date", release_version="1.1.0")
        self.refused("not both", release_version="1.1.0", support_end="2031-12-31", release_date="2026-12-31")
        self.refused("invalid athanor_support_end", release_version="1.1.0", support_end="2031-02-30")
        self.refused("invalid athanor_release_date", release_version="1.1.0", release_date="2026-13-01")

    def test_a_malformed_version_is_refused(self):
        for version in ("v1.1", "1", "1.1-rc1", "latest"):
            with self.subTest(version=version):
                self.refused("invalid athanor_release_version", release_version=version)


if __name__ == "__main__":
    unittest.main()
