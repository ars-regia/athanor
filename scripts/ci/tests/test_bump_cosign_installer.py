"""Tests for scripts/ci/bump_cosign_installer.py (#1718), with a fake network."""

import hashlib
import importlib.util
import pathlib
import re
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
SPEC = importlib.util.spec_from_file_location(
    "bump_cosign_installer", ROOT / "scripts/ci/bump_cosign_installer.py"
)
bump = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(bump)

OLD = "1" * 40
NEW = "2" * 40
BINARY = b"\x7fELF a cosign"
DIGEST = hashlib.sha256(BINARY).hexdigest()
INSTALL_TEXT = (
    "CARGO_DENY_SHA256=" + "a" * 64 + "\n"
    f"COSIGN_INSTALLER={OLD}\n"
    "COSIGN_VERSION=v3.1.5\n"
    "COSIGN_URL=https://github.com/sigstore/cosign/releases/download/$COSIGN_VERSION/cosign-linux-amd64\n"
    "COSIGN_SHA256=" + "b" * 64 + "\n"
)
ACTION = (
    "name: cosign-installer\ninputs:\n  cosign-release:\n"
    "    description: 'cosign release version to be installed'\n    required: false\n"
    "    default: 'v3.2.0'\n  install-dir:\n    default: '$HOME/.cosign'\n"
    "runs:\n  steps:\n    - run: |\n"
    "        bootstrap_version='v3.2.0'\n"
    f'        bootstrap_linux_amd64_sha="{DIGEST}"\n'
)


def network(action=ACTION, checksums=None, binary=BINARY):
    checksums = (
        checksums
        if checksums is not None
        else (
            f"{'c' * 64}  cosign-darwin-amd64\n{DIGEST}  cosign-linux-amd64\n{'d' * 64}  cosign-linux-amd64.sig\n"
        )
    )
    pages = {
        bump.ACTION_URL.format(commit=NEW): action.encode(),
        bump.RELEASE_URL.format(
            version="v3.2.0", name="cosign_checksums.txt"
        ): checksums.encode(),
        bump.RELEASE_URL.format(version="v3.2.0", name=bump.ASSET): binary,
    }
    fetched = []

    def fetch(url):
        fetched.append(url)
        if url not in pages:
            raise OSError(f"no such page in the fake network: {url}")
        return pages[url]

    return fetch, fetched


class BumpCosignInstallerTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.install = pathlib.Path(self.tmp.name) / "install-tools.sh"
        self.install.write_text(INSTALL_TEXT, encoding="utf-8")

    def tearDown(self):
        self.tmp.cleanup()

    def test_moves_the_three_lines_to_the_installer_s_default_cosign(self):
        fetch, fetched = network()
        self.assertTrue(bump.bump(NEW, fetch=fetch, install=self.install))
        text = self.install.read_text(encoding="utf-8")
        self.assertIn(f"\nCOSIGN_INSTALLER={NEW}\n", text)
        self.assertIn("\nCOSIGN_VERSION=v3.2.0\n", text)
        self.assertIn(f"\nCOSIGN_SHA256={DIGEST}\n", text)
        self.assertIn("/download/$COSIGN_VERSION/cosign-linux-amd64\n", text)
        self.assertIn("CARGO_DENY_SHA256=" + "a" * 64, text)
        self.assertEqual(len(fetched), 3)

    def test_a_second_run_changes_nothing(self):
        fetch, _ = network()
        bump.bump(NEW, fetch=fetch, install=self.install)
        self.assertFalse(bump.bump(NEW, fetch=fetch, install=self.install))

    def test_a_binary_that_does_not_match_the_checksums_changes_nothing(self):
        fetch, _ = network(binary=b"something else")
        with self.assertRaisesRegex(RuntimeError, "cosign_checksums.txt says"):
            bump.bump(NEW, fetch=fetch, install=self.install)
        self.assertEqual(self.install.read_text(encoding="utf-8"), INSTALL_TEXT)

    def test_an_action_without_a_default_release_changes_nothing(self):
        fetch, _ = network(action="inputs:\n  cosign-release:\n    required: false\n")
        with self.assertRaisesRegex(RuntimeError, "no default"):
            bump.bump(NEW, fetch=fetch, install=self.install)
        self.assertEqual(self.install.read_text(encoding="utf-8"), INSTALL_TEXT)

    def test_a_default_other_than_the_bootstrap_cosign_changes_nothing(self):
        fetch, fetched = network(
            action=ACTION.replace(
                "bootstrap_version='v3.2.0'", "bootstrap_version='v3.1.5'"
            )
        )
        with self.assertRaisesRegex(RuntimeError, "bootstrap cosign is v3.1.5"):
            bump.bump(NEW, fetch=fetch, install=self.install)
        self.assertEqual(len(fetched), 1)
        self.assertEqual(self.install.read_text(encoding="utf-8"), INSTALL_TEXT)

    def test_checksums_that_disagree_with_the_installer_s_digest_change_nothing(self):
        fetch, _ = network(
            checksums=f"{'e' * 64}  cosign-linux-amd64\n", binary=b"swapped"
        )
        with self.assertRaisesRegex(RuntimeError, "action.yml pins"):
            bump.bump(NEW, fetch=fetch, install=self.install)
        self.assertEqual(self.install.read_text(encoding="utf-8"), INSTALL_TEXT)

    def test_an_action_without_a_bootstrap_digest_changes_nothing(self):
        fetch, _ = network(
            action=ACTION.replace("bootstrap_linux_amd64_sha", "bootstrap_arm64_sha")
        )
        with self.assertRaisesRegex(
            RuntimeError, "expected one bootstrap_linux_amd64_sha="
        ):
            bump.bump(NEW, fetch=fetch, install=self.install)
        self.assertEqual(self.install.read_text(encoding="utf-8"), INSTALL_TEXT)

    def test_checksums_without_exactly_one_linux_amd64_entry_change_nothing(self):
        for checksums in (
            f"{'c' * 64}  cosign-darwin-amd64\n",
            f"{DIGEST}  cosign-linux-amd64\n" * 2,
        ):
            fetch, _ = network(checksums=checksums)
            with self.assertRaisesRegex(RuntimeError, "expected one SHA-256"):
                bump.bump(NEW, fetch=fetch, install=self.install)
        self.assertEqual(self.install.read_text(encoding="utf-8"), INSTALL_TEXT)

    def test_refuses_an_abbreviated_commit_before_fetching(self):
        fetch, fetched = network()
        with self.assertRaisesRegex(RuntimeError, "not a full 40-character commit"):
            bump.bump(NEW[:12], fetch=fetch, install=self.install)
        self.assertEqual(fetched, [])

    def test_a_file_without_the_three_lines_changes_nothing(self):
        self.install.write_text("COSIGN_VERSION=v3.1.5\n", encoding="utf-8")
        fetch, _ = network()
        with self.assertRaisesRegex(RuntimeError, "COSIGN_INSTALLER="):
            bump.bump(NEW, fetch=fetch, install=self.install)
        self.assertEqual(
            self.install.read_text(encoding="utf-8"), "COSIGN_VERSION=v3.1.5\n"
        )

    def test_the_repository_s_install_tools_holds_the_three_lines_once(self):
        text = bump.INSTALL.read_text(encoding="utf-8")
        current = {
            name: re.search(rf"(?m)^{name}=(\S+)$", text).group(1)
            for name in ("COSIGN_INSTALLER", "COSIGN_VERSION", "COSIGN_SHA256")
        }
        self.assertEqual(bump.rewrite(text, *current.values()), text)

    def test_main_reports_a_failure_and_exits_1(self):
        self.assertEqual(bump.main(["not-a-commit"]), 1)
        self.assertEqual(bump.main([]), 2)


if __name__ == "__main__":
    unittest.main()
