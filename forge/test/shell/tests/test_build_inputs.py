import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

SHELL = Path(__file__).resolve().parent.parent


def digest(directory):
    return subprocess.run(
        ["bash", str(SHELL / "build-inputs.sh"), str(directory)],
        check=True, capture_output=True, text=True,
    ).stdout.strip()


class BuildInputs(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        shutil.copy(SHELL / "Containerfile", self.dir)

    def tearDown(self):
        self.tmp.cleanup()

    def test_stable_and_a_sha256(self):
        self.assertRegex(digest(self.dir), r"[0-9a-f]{64}")
        self.assertEqual(digest(self.dir), digest(self.dir))

    def test_changes_with_the_containerfile(self):
        before = digest(self.dir)
        with open(self.dir / "Containerfile", "a", encoding="utf-8") as f:
            f.write("RUN true\n")
        self.assertNotEqual(before, digest(self.dir))

    def test_changes_with_the_rig_base(self):
        before = digest(self.dir)
        (self.dir / "rig-image.digest").write_text("sha256:" + "0" * 64 + "\n")
        self.assertNotEqual(before, digest(self.dir))

    def test_a_missing_containerfile_fails(self):
        (self.dir / "Containerfile").unlink()
        with self.assertRaises(subprocess.CalledProcessError):
            digest(self.dir)

    @staticmethod
    def pinned_stages(text):
        """Stages whose FROM is pinned by a digest that build-inputs.sh hashes: a literal
        sha256, or an ARG whose default is a literal sha256 in the same Containerfile. An ARG
        without a default (or one rig.sh could override) is not a pin."""
        defaults = dict(re.findall(r"(?m)^ARG\s+(\w+)=(sha256:[0-9a-f]{64})\s*$", text))
        stages = []
        for ref, name in re.findall(r"(?im)^FROM\s+(\S+)\s+AS\s+(\S+)$", text):
            digest_part = ref.partition("@")[2]
            var = re.fullmatch(r"\$\{(\w+)\}", digest_part)
            if re.fullmatch(r"sha256:[0-9a-f]{64}", digest_part) or (var and var.group(1) in defaults):
                stages.append(name)
        return stages

    def test_the_containerfile_takes_nothing_from_the_context(self):
        # build-inputs.sh hashes only the Containerfile and rig-image.digest: a file copied or
        # mounted into the build would change the stage without changing the hash. A mount from a
        # stage the Containerfile pins by digest is in the hash already.
        text = (SHELL / "Containerfile").read_text(encoding="utf-8")
        pinned = self.pinned_stages(text)
        found = [
            line
            for line in re.findall(r"(?im)^\s*(?:COPY|ADD)\b.*$|--mount\b.*$", text)
            if not any(re.match(rf"--mount=type=bind,from={re.escape(s)},", line) for s in pinned)
        ]
        self.assertEqual(found, [], "add these inputs to build-inputs.sh, then update this test")

    def test_an_arg_without_a_default_is_not_a_pin(self):
        text = "ARG D\nFROM r/x@${D} AS tier2-repo\n"
        self.assertEqual(self.pinned_stages(text), [])
        self.assertEqual(self.pinned_stages("ARG D=sha256:" + "a" * 64 + "\nFROM r/x@${D} AS t\n"), ["t"])
        self.assertEqual(self.pinned_stages("FROM r/x@sha256:" + "b" * 64 + " AS t\n"), ["t"])

    def test_rig_sh_overrides_the_rig_base_alone(self):
        # a --build-arg would change the stage without changing the hash of its inputs
        args = re.findall(r"--build-arg(?:\s+|=)\S+", (SHELL / "rig.sh").read_text(encoding="utf-8"))
        self.assertTrue(args)
        self.assertFalse([a for a in args if "RIG_BASE=" not in a], args)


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
