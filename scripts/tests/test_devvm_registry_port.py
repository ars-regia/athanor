"""Unit tests of start_registry in scripts/devvm/acceptance/lib.sh (#1772): a registry container
created earlier on another port is refused with the port to use, not pushed to on ACC_PORT
(python3 -B -m unittest discover -s scripts/tests -t scripts/tests -p test_devvm_registry_port.py).

lib.sh is sourced in its CI mode, which defines die and reads no dev VM configuration; podman,
systemctl and curl are stubs that log their calls.
"""

import os
import pathlib
import shutil
import subprocess
import tempfile
import unittest

LIB = pathlib.Path(__file__).resolve().parents[1] / "devvm" / "acceptance" / "lib.sh"

PODMAN = """#!/bin/bash
echo "podman $*" >> "$T/log"
case $1 in
  container) [[ $2 == exists ]] && exit 0; echo "$BOUND" ;;
esac
"""
ANSWER = """#!/bin/bash
echo "${0##*/} $*" >> "$T/log"
"""


class StartRegistry(unittest.TestCase):
    def setUp(self):
        self.tmp = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        bin_ = self.tmp / "bin"
        bin_.mkdir()
        for name, body in (("podman", PODMAN), ("systemctl", ANSWER), ("curl", ANSWER)):
            (bin_ / name).write_text(body)
            (bin_ / name).chmod(0o755)
        self.env = dict(
            os.environ,
            T=str(self.tmp),
            PATH=f"{bin_}:{os.environ['PATH']}",
            ACC_CI="1",
            ATHANOR_UPDATE_TO="sha256:" + "0" * 64,
            ATHANOR_UPDATE_CLASS="feature",
            ATHANOR_UPDATE_REPOSITORY="r",
            ATHANOR_UPDATE_MIRROR="m",
            ACC_CI_OUT=str(self.tmp),
            SSH_PORT="2222",
            ACC_SSH_KEY="k",
            SYSTEM_IMAGE="s",
        )

    def run_start(self, bound, port="5000"):
        env = dict(self.env, BOUND=bound, ACC_PORT=port)
        return subprocess.run(
            ["bash", "-c", f'source "{LIB}" && start_registry'],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )

    def test_another_port_is_refused_with_the_port_to_use(self):
        result = self.run_start("5001 ")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("ACC_PORT=5001", result.stderr)
        self.assertNotIn("curl", (self.tmp / "log").read_text())

    def test_two_bindings_are_refused(self):
        result = self.run_start("5000 5002 ")
        self.assertNotEqual(result.returncode, 0)

    def test_the_same_port_is_used(self):
        result = self.run_start("5001 ", port="5001")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "curl -fsS -o /dev/null http://127.0.0.1:5001/v2/",
            (self.tmp / "log").read_text(),
        )


# The CI run's trust environment must not reach the scripts under test (#1257).
import os as _os  # noqa: E402
from unittest import mock as _mock  # noqa: E402

TRUST_ENV = ("GITHUB_BASE_REF", "GITHUB_REF", "GITHUB_REPOSITORY", "GITHUB_SERVER_URL", "TIER_TRUSTED_REFS",
             "GITHUB_ACTIONS", "GH_TOKEN", "GITHUB_TOKEN", "GITHUB_HEAD_REF", "GITHUB_REPOSITORY_OWNER")
_environ = _mock.patch.dict(_os.environ)


def setUpModule():
    _environ.start()
    for name in TRUST_ENV:
        _os.environ.pop(name, None)


def tearDownModule():
    _environ.stop()


if __name__ == "__main__":
    unittest.main()
