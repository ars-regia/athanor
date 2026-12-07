"""Unit tests of the os-release assertion of scripts/verify.py os-release
(python3 -B -m unittest discover -s scripts/tests -v)."""

import importlib.util
import os
import pathlib
import tempfile
import unittest
from unittest import mock

ROOT = pathlib.Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("verify", ROOT / "scripts" / "verify.py")
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)


class OsRelease(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        self.path = self.root / verify.OS_RELEASE
        self.path.parent.mkdir(parents=True)
        (self.root / verify.FEDORA_RELEASE).write_text("Athanor OS release 43 (Forty Three)\n")

    def tearDown(self):
        self.tmp.cleanup()

    def problems(self, text, release_version=None):
        self.path.write_text(text)
        return verify.os_release_problems(self.root, release_version=release_version)

    def test_the_shipped_file_passes(self):
        self.assertEqual(verify.os_release_problems(), [])

    def test_key_value_lines_and_blank_lines_pass(self):
        self.assertEqual(self.problems('NAME="Athanor OS"\n\nID=athanor\nVERSION_ID=43\n'), [])

    def test_a_comment_line_fails(self):
        # bootc-image-builder rejects it with "readOSRelease: invalid input".
        self.assertEqual(
            self.problems("ID=athanor\n# support end\nVERSION_ID=43\n"),
            [
                f"{verify.OS_RELEASE}:2: not KEY=VALUE, bootc-image-builder rejects it: # support end"
            ],
        )

    def test_a_fedora_release_of_another_version_fails(self):
        self.assertEqual(
            self.problems("ID=athanor\nVERSION_ID=45\n"),
            [f"{verify.FEDORA_RELEASE}: names release 43, os-release VERSION_ID is 45"],
        )

    def test_a_missing_os_release_is_named(self):
        (problem,) = verify.os_release_problems(self.root)
        self.assertTrue(problem.startswith(f"{verify.OS_RELEASE}: cannot read"), problem)

    def test_a_missing_fedora_release_is_named(self):
        self.path.write_text("ID=athanor\nVERSION_ID=45\n")
        (self.root / verify.FEDORA_RELEASE).unlink()
        (problem,) = verify.os_release_problems(self.root)
        self.assertTrue(problem.startswith(f"{verify.FEDORA_RELEASE}: cannot read"), problem)

    def test_pre_1_0_without_support_end_passes(self):
        self.assertEqual(self.problems("ID=athanor\nVERSION_ID=43\n", release_version="0.10.0"), [])

    def test_pre_1_0_with_support_end_fails(self):
        self.assertEqual(
            self.problems("ID=athanor\nVERSION_ID=43\nSUPPORT_END=2031-12-31\n", release_version="0.10.0"),
            [f"{verify.OS_RELEASE}: pre-1.0 release 0.10.0 must not set SUPPORT_END (ADR-0081)"],
        )

    def test_1_0_without_support_end_fails(self):
        self.assertEqual(
            self.problems("ID=athanor\nVERSION_ID=43\n", release_version="1.0.0"),
            [f"{verify.OS_RELEASE}: missing SUPPORT_END for release 1.0.0 (ADR-0081)"],
        )

    def test_1_0_with_valid_support_end_passes(self):
        self.assertEqual(
            self.problems("ID=athanor\nVERSION_ID=43\nSUPPORT_END=2031-12-31\n", release_version="1.0.0"),
            [],
        )

    def test_1_0_with_invalid_support_end_fails(self):
        self.assertEqual(
            self.problems("ID=athanor\nVERSION_ID=43\nSUPPORT_END=2031-02-30\n", release_version="1.0.0"),
            [f"{verify.OS_RELEASE}: invalid SUPPORT_END='2031-02-30', expected YYYY-MM-DD"],
        )

    def test_env_var_release_version_enforces_support_end(self):
        self.path.write_text("ID=athanor\nVERSION_ID=43\n")
        with mock.patch.dict(os.environ, {"ATHANOR_RELEASE_VERSION": "1.0.0"}):
            self.assertEqual(
                verify.os_release_problems(self.root),
                [f"{verify.OS_RELEASE}: missing SUPPORT_END for release 1.0.0 (ADR-0081)"],
            )


if __name__ == "__main__":
    unittest.main()
