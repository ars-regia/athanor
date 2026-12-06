"""No Containerfile of the repository turns off the OpenPGP check of the packages it installs:
packages newer than a release base come only from signed RPMs (ADR-0153, decision 6)
(python3 -B -m unittest discover -s scripts/tests -v)."""

import pathlib
import re
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
GPGCHECK_OFF = re.compile(
    r"--no-?gpgchecks?\b|gpgcheck\s*=\s*(?:0|no|off|false)\b", re.I
)


class ContainerfileGpgcheck(unittest.TestCase):
    def test_the_pattern_finds_every_spelling(self):
        for line in (
            "dnf5 install --nogpgcheck x",
            "dnf -y --no-gpgchecks install x",
            "--setopt=gpgcheck=0",
            "--setopt=localpkg_gpgcheck=False",
            "echo repo_gpgcheck=no >> f",
            "gpgcheck = off",
        ):
            with self.subTest(line=line):
                self.assertRegex(line, GPGCHECK_OFF)
        for line in ("dnf5 -y upgrade", "--setopt=gpgcheck=1", "gpgcheck=True"):
            with self.subTest(line=line):
                self.assertNotRegex(line, GPGCHECK_OFF)

    def test_no_containerfile_turns_the_check_off(self):
        names = subprocess.run(
            ["git", "-C", str(ROOT), "ls-files", "-z"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        containerfiles = [
            n for n in names.split("\0") if "Containerfile" in pathlib.PurePath(n).name
        ]
        self.assertIn("system/Containerfile", containerfiles)
        found = [
            f"{name}:{number}: {line.strip()}"
            for name in containerfiles
            for number, line in enumerate((ROOT / name).read_text().splitlines(), 1)
            if GPGCHECK_OFF.search(line)
        ]
        self.assertEqual(found, [])


if __name__ == "__main__":
    unittest.main()
