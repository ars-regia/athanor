"""Tests for scripts/ci/sync_cargo_locks.py and dependabot-cargo-locks.yml (#1719)."""

import base64
import importlib.util
import pathlib
import subprocess
import tempfile
import unittest
from unittest import mock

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

    def _steps(self):
        doc = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
        return doc["jobs"]["sync"]["steps"]

    def test_only_dependabot_runs_start_the_job(self):
        doc = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
        self.assertIn(
            "github.event.workflow_run.actor.login == 'dependabot[bot]'", doc["jobs"]["sync"]["if"]
        )

    def test_no_checkout_keeps_a_credential(self):
        checkouts = [s for s in self._steps() if s.get("uses", "").startswith("actions/checkout@")]
        self.assertEqual(len(checkouts), 2)
        for step in checkouts:
            self.assertIs(step["with"]["persist-credentials"], False, step)
            self.assertNotIn("token", step["with"])
        self.assertNotIn("artipacked", WORKFLOW.read_text(encoding="utf-8"))

    def test_scripts_run_from_the_default_branch_and_the_pull_request_is_data(self):
        checkouts = {
            s["with"]["path"]: s["with"]
            for s in self._steps()
            if s.get("uses", "").startswith("actions/checkout@")
        }
        self.assertNotIn("ref", checkouts["trusted"])
        self.assertEqual(checkouts["pr"]["ref"], "${{ github.event.workflow_run.head_sha }}")
        runs = [s["run"] for s in self._steps() if "run" in s]
        self.assertTrue(runs)
        for run in runs:
            self.assertTrue(run.startswith("python3 -B trusted/scripts/ci/sync_cargo_locks.py --root pr "), run)

    def test_the_token_is_minted_after_cargo_and_only_the_push_step_sees_it(self):
        steps = self._steps()
        names = [s.get("id") or s.get("run", "") for s in steps]
        sync_at = next(i for i, n in enumerate(names) if "--commit" in n)
        token_at = names.index("app-token")
        push_at = next(i for i, n in enumerate(names) if "--push" in n)
        self.assertLess(sync_at, token_at)
        self.assertLess(token_at, push_at)
        users = [i for i, s in enumerate(steps) if "steps.app-token" in yaml.safe_dump(s)]
        self.assertEqual(users, [push_at])
        self.assertEqual(
            steps[push_at]["env"]["ATHANOR_PUSH_TOKEN"], "${{ steps.app-token.outputs.token }}"
        )
        self.assertNotIn("permission-pull-requests", steps[token_at]["with"])


BRANCH = "dependabot/cargo/serde_json-1.0.157"


class CommitAndPushTest(unittest.TestCase):
    def _repo(self, tmp):
        root = pathlib.Path(tmp)
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]
        subprocess.run([*git, "init", "-q"], cwd=root, check=True)
        (root / "fuzz").mkdir()
        (root / "fuzz" / "Cargo.lock").write_text("old\n", encoding="utf-8")
        subprocess.run([*git, "add", "."], cwd=root, check=True)
        subprocess.run([*git, "commit", "-q", "-m", "base"], cwd=root, check=True)
        return root, sync._git(root, "rev-parse", "HEAD")

    def test_commit_makes_one_commit_without_touching_the_checkout_config(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, base = self._repo(tmp)
            (root / "fuzz" / "Cargo.lock").write_text("new\n", encoding="utf-8")
            sync.commit(["fuzz/Cargo.lock"], root)
            self.assertEqual(sync._git(root, "rev-parse", "HEAD^"), base)
            self.assertEqual(sync._git(root, "log", "-1", "--format=%an"), "athanor-bump")
            self.assertEqual(sync._git(root, "status", "--porcelain"), "")
            local = subprocess.run(
                ["git", "config", "--local", "--get", "user.name"], cwd=root, capture_output=True
            )
            self.assertNotEqual(local.returncode, 0)

    def test_commit_with_nothing_changed_makes_no_commit(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, base = self._repo(tmp)
            sync.commit([], root)
            self.assertEqual(sync._git(root, "rev-parse", "HEAD"), base)

    def test_push_is_skipped_when_nothing_was_committed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, base = self._repo(tmp)
            self.assertFalse(sync.push(BRANCH, base, root, environ={}))

    def test_push_refuses_a_branch_outside_dependabot_cargo(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, base = self._repo(tmp)
            with self.assertRaisesRegex(RuntimeError, "not a dependabot/cargo/ branch"):
                sync.push("iso-v0", base, root, environ={})

    def test_push_refuses_a_head_that_is_not_one_commit_on_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, base = self._repo(tmp)
            (root / "fuzz" / "Cargo.lock").write_text("new\n", encoding="utf-8")
            sync.commit(["fuzz/Cargo.lock"], root)
            (root / "fuzz" / "Cargo.lock").write_text("newer\n", encoding="utf-8")
            sync.commit(["fuzz/Cargo.lock"], root)
            with self.assertRaisesRegex(RuntimeError, "not one commit on top of"):
                sync.push(BRANCH, base, root, environ={"ATHANOR_PUSH_TOKEN": "t", "GITHUB_REPOSITORY": "o/r"})

    def test_push_needs_the_token(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, base = self._repo(tmp)
            (root / "fuzz" / "Cargo.lock").write_text("new\n", encoding="utf-8")
            sync.commit(["fuzz/Cargo.lock"], root)
            with self.assertRaisesRegex(RuntimeError, "ATHANOR_PUSH_TOKEN"):
                sync.push(BRANCH, base, root, environ={"GITHUB_REPOSITORY": "o/r"})

    def test_push_is_a_plain_push_with_the_token_only_in_the_environment(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, base = self._repo(tmp)
            (root / "fuzz" / "Cargo.lock").write_text("new\n", encoding="utf-8")
            sync.commit(["fuzz/Cargo.lock"], root)
            real = sync._git
            calls = []

            def fake(root_dir, *args, env=None):
                if args[0] == "push":
                    calls.append((args, env))
                    return ""
                return real(root_dir, *args, env=env)

            with mock.patch.object(sync, "_git", side_effect=fake):
                pushed = sync.push(
                    BRANCH, base, root, environ={"ATHANOR_PUSH_TOKEN": "s3cret", "GITHUB_REPOSITORY": "o/r"}
                )
            self.assertTrue(pushed)
            ((args, env),) = calls
            self.assertEqual(args, ("push", "https://github.com/o/r.git", f"HEAD:refs/heads/{BRANCH}"))
            self.assertNotIn("s3cret", " ".join(args))
            header = base64.b64encode(b"x-access-token:s3cret").decode()
            self.assertEqual(env["GIT_CONFIG_VALUE_0"], f"AUTHORIZATION: basic {header}")

    def test_main_syncs_the_tree_given_as_root(self):
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(sync, "sync_all", return_value=[]) as sync_all:
                self.assertEqual(sync.main(["--root", tmp, "--commit"]), 0)
            sync_all.assert_called_once_with(pathlib.Path(tmp).resolve())

    def test_main_push_needs_base(self):
        with self.assertRaises(SystemExit):
            sync.main(["--push", BRANCH])


if __name__ == "__main__":
    unittest.main()
