"""Tests for scripts/ci/sync_cargo_locks.py and dependabot-cargo-locks.yml (#1719)."""

import importlib.util
import pathlib
import subprocess
import tempfile
import unittest

import yaml

ROOT = pathlib.Path(__file__).resolve().parents[3]
WORKFLOW = ROOT / ".github" / "workflows" / "dependabot-cargo-locks.yml"


def _load(name, relpath):
    spec = importlib.util.spec_from_file_location(name, ROOT / relpath)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


sync = _load("sync_cargo_locks", "scripts/ci/sync_cargo_locks.py")
verify = _load("verify", "scripts/verify.py")


def _lock_text(packages):
    chunks = ["version = 3\n"]
    for name, version, source in packages:
        chunks.append(f'[[package]]\nname = "{name}"\nversion = "{version}"\n')
        if source is not None:
            chunks.append(f'source = "{source}"\n')
    return "\n".join(chunks)


REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
GIT_SRC = "git+https://github.com/Smithay/smithay?rev=bbbb#bbbb"
GIT_OLD = "git+https://github.com/Smithay/smithay?rev=aaaa#aaaa"


class SyncCargoLocksTest(unittest.TestCase):
    def test_already_in_sync_returns_false_without_running_cargo(self):
        root_text = _lock_text([("pin-project-lite", "0.2.19", REGISTRY)])
        sub_text = _lock_text([("pin-project-lite", "0.2.19", REGISTRY)])
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = pathlib.Path(tmp)
            (tmp_path / "fuzz").mkdir()
            (tmp_path / "fuzz" / "Cargo.lock").write_text(sub_text, encoding="utf-8")
            calls = []

            def fake_run(cmd, **kwargs):
                calls.append(cmd)
                return subprocess.CompletedProcess(cmd, 0, "", "")

            changed = sync.sync_sub_lock(
                root_text, "fuzz/Cargo.lock", verify, run_cmd=fake_run, root_dir=tmp_path
            )
            self.assertFalse(changed)
            self.assertEqual(calls, [])

    def test_updates_registry_and_git_packages_to_match_root(self):
        root_text = _lock_text(
            [
                ("pin-project-lite", "0.2.19", REGISTRY),
                ("smithay", "0.7.0", GIT_SRC),
            ]
        )
        sub_text = _lock_text(
            [
                ("pin-project-lite", "0.2.17", REGISTRY),
                ("smithay", "0.7.0", GIT_OLD),
            ]
        )
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = pathlib.Path(tmp)
            (tmp_path / "fuzz").mkdir()
            lock_file = tmp_path / "fuzz" / "Cargo.lock"
            lock_file.write_text(sub_text, encoding="utf-8")
            calls = []

            def fake_run(cmd, **kwargs):
                calls.append(cmd)
                if "-p" in cmd and "pin-project-lite@0.2.17" in cmd:
                    current = lock_file.read_text(encoding="utf-8")
                    lock_file.write_text(current.replace("0.2.17", "0.2.19"), encoding="utf-8")
                elif "-p" in cmd and "smithay" in cmd:
                    current = lock_file.read_text(encoding="utf-8")
                    lock_file.write_text(current.replace(GIT_OLD, GIT_SRC), encoding="utf-8")
                return subprocess.CompletedProcess(cmd, 0, "", "")

            changed = sync.sync_sub_lock(
                root_text, "fuzz/Cargo.lock", verify, run_cmd=fake_run, root_dir=tmp_path
            )
            self.assertTrue(changed)
            self.assertIn(
                [
                    "cargo",
                    "update",
                    "--manifest-path",
                    "fuzz/Cargo.toml",
                    "-p",
                    "pin-project-lite@0.2.17",
                    "--precise",
                    "0.2.19",
                ],
                calls,
            )
            self.assertIn(
                ["cargo", "update", "--manifest-path", "fuzz/Cargo.toml", "-p", "smithay"],
                calls,
            )

    def test_unused_patch_fails(self):
        root_text = _lock_text([("pin-project-lite", "0.2.19", REGISTRY)])
        sub_text = (
            _lock_text([("pin-project-lite", "0.2.19", REGISTRY)])
            + '\n[[patch.unused]]\nname = "accesskit_atspi_common"\nversion = "0.21.0"\n'
        )
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = pathlib.Path(tmp)
            (tmp_path / "fuzz").mkdir()
            (tmp_path / "fuzz" / "Cargo.lock").write_text(sub_text, encoding="utf-8")
            with self.assertRaisesRegex(RuntimeError, r"patch\.unused"):
                sync.sync_sub_lock(
                    root_text, "fuzz/Cargo.lock", verify, root_dir=tmp_path
                )


class DependabotCargoLocksWorkflowTest(unittest.TestCase):
    def test_workflow_guards_branch_and_repository(self):
        doc = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
        trigger = doc[True]["workflow_run"]
        self.assertEqual(trigger["workflows"], ["Pull Request"])
        self.assertEqual(trigger["branches"], ["dependabot/cargo/**"])
        condition = doc["jobs"]["sync"]["if"]
        self.assertIn("head_repository.full_name == github.repository", condition)
        self.assertIn("startsWith(github.event.workflow_run.head_branch, 'dependabot/cargo/')", condition)
        self.assertIn("conclusion == 'failure'", condition)


if __name__ == "__main__":
    unittest.main()
