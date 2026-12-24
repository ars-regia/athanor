"""bump.py follows ARG FEDORA_VERSION of system/Containerfile (python3 -B -m unittest discover -s forge/specs/azoth/tests -v)."""

import pathlib
import sys
import tempfile
import unittest
from unittest import mock

AZOTH = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(AZOTH))
import bump  # noqa: E402

class ReleaseTest(unittest.TestCase):
    def containerfile(self, text):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = pathlib.Path(tmp.name) / "Containerfile"
        path.write_text(text)
        patcher = mock.patch.object(bump, "SYSTEM_CONTAINERFILE", path)
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_the_repository_is_at_45(self):
        self.assertEqual(bump.fedora_version(), 45)

    def test_every_derived_value_follows_the_containerfile(self):
        # 99, not the repository's own release: the values must come from the patched file.
        self.containerfile("FROM scratch\nARG FEDORA_VERSION=99\nENV FEDORA_VERSION=$FEDORA_VERSION\n")
        self.assertEqual(bump.fedora_version(), 99)
        self.assertEqual(bump.fedora_releases("7.2.11-300.fc45"), ("F99", "F100"))

    def test_the_kernel_never_moves_back_from_its_pinned_release(self):
        # The kernel source runs ahead of the image: FEDORA_VERSION 43, pin fc45.
        self.containerfile("FROM scratch\nARG FEDORA_VERSION=43\n")
        self.assertEqual(bump.fedora_releases("7.2.11-300.fc45"), ("F45", "F46"))
        with mock.patch.object(bump, "http", return_value=(200, b'{"pages": 1, "updates": []}')) as http:
            self.assertEqual(bump.fedora_kernels("7.2.11-300.fc45"), {})
        self.assertEqual([c.args[0].count("releases=F45") for c in http.call_args_list], [1, 0])
        self.assertEqual([c.args[0].count("releases=F46") for c in http.call_args_list], [0, 1])
        with self.assertRaisesRegex(SystemExit, "no Fedora release"):
            bump.fedora_releases("7.2.11-300.el9")

    def test_a_missing_or_malformed_line_is_an_error(self):
        for text in ("FROM scratch\n", "ARG FEDORA_VERSION=\n", "ARG FEDORA_VERSION=rawhide\n"):
            with self.subTest(text=text):
                self.containerfile(text)
                with self.assertRaisesRegex(SystemExit, "ARG FEDORA_VERSION"):
                    bump.fedora_version()


if __name__ == "__main__":
    unittest.main()
