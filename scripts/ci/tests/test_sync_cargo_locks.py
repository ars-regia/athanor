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
            manifest = str(tmp_path.resolve() / "fuzz" / "Cargo.toml")
            self.assertIn(
                [
                    "cargo",
                    "update",
                    "--manifest-path",
                    manifest,
                    "-p",
                    "pin-project-lite@0.2.17",
                    "--precise",
                    "0.2.19",
                ],
                calls,
            )
            self.assertIn(
                ["cargo", "update", "--manifest-path", manifest, "-p", "smithay"],
                calls,
            )

    def test_cargo_runs_outside_the_tree_it_syncs(self):
        root_text = _lock_text([("pin-project-lite", "0.2.19", REGISTRY)])
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = pathlib.Path(tmp)
            (tmp_path / "fuzz").mkdir()
            lock_file = tmp_path / "fuzz" / "Cargo.lock"
            lock_file.write_text(_lock_text([("pin-project-lite", "0.2.17", REGISTRY)]), encoding="utf-8")
            seen = []

            def fake_run(cmd, cwd=None, **kwargs):
                seen.append(pathlib.Path(cwd))
                self.assertEqual(list(pathlib.Path(cwd).iterdir()), [])
                lock_file.write_text(root_text, encoding="utf-8")
                return subprocess.CompletedProcess(cmd, 0, "", "")

            sync.sync_sub_lock(root_text, "fuzz/Cargo.lock", verify, run_cmd=fake_run, root_dir=tmp_path)
            self.assertEqual(len(seen), 1)
            self.assertNotIn(tmp_path.resolve(), seen[0].resolve().parents)

    def test_a_crate_an_earlier_update_moved_is_not_updated_again(self):
        # cargo update of tracing moves tracing-attributes too, and refuses its old version after it.
        root_text = _lock_text([("tracing", "0.1.45", REGISTRY), ("tracing-attributes", "0.1.32", REGISTRY)])
        sub_text = _lock_text([("tracing", "0.1.44", REGISTRY), ("tracing-attributes", "0.1.31", REGISTRY)])
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = pathlib.Path(tmp)
            (tmp_path / "fuzz").mkdir()
            lock_file = tmp_path / "fuzz" / "Cargo.lock"
            lock_file.write_text(sub_text, encoding="utf-8")
            specs = []

            def fake_run(cmd, **kwargs):
                spec = cmd[cmd.index("-p") + 1]
                specs.append(spec)
                name, old = spec.split("@")
                if f'name = "{name}"\nversion = "{old}"' not in lock_file.read_text(encoding="utf-8"):
                    return subprocess.CompletedProcess(cmd, 101, "", f"`{spec}` did not match any packages")
                lock_file.write_text(root_text, encoding="utf-8")
                return subprocess.CompletedProcess(cmd, 0, "", "")

            self.assertTrue(
                sync.sync_sub_lock(root_text, "fuzz/Cargo.lock", verify, run_cmd=fake_run, root_dir=tmp_path)
            )
            self.assertEqual(specs, ["tracing@0.1.44"])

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

    def _jobs(self):
        return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]

    def _all_steps(self):
        return [step for job in self._jobs().values() for step in job["steps"]]

    def test_only_dependabot_runs_start_the_job(self):
        condition = self._jobs()["sync"]["if"]
        self.assertNotIn("||", condition)
        clauses = [c.strip(" ${}\n") for c in condition.split("&&")]
        self.assertIn("github.event.workflow_run.actor.login == 'dependabot[bot]'", clauses)

    def test_no_checkout_keeps_a_credential(self):
        checkouts = [s for s in self._all_steps() if s.get("uses", "").startswith("actions/checkout@")]
        self.assertEqual(len(checkouts), 4)
        for step in checkouts:
            self.assertIs(step["with"]["persist-credentials"], False, step)
            self.assertNotIn("token", step["with"])
        self.assertNotIn("artipacked", WORKFLOW.read_text(encoding="utf-8"))

    def test_scripts_run_from_the_default_branch_and_the_pull_request_is_data(self):
        for name, job in self._jobs().items():
            checkouts = {
                s["with"]["path"]: s["with"]
                for s in job["steps"]
                if s.get("uses", "").startswith("actions/checkout@")
            }
            self.assertNotIn("ref", checkouts["trusted"], name)
            self.assertEqual(checkouts["pr"]["ref"], "${{ github.event.workflow_run.head_sha }}", name)
        runs = [s["run"] for s in self._all_steps() if "run" in s]
        self.assertEqual(len(runs), 3)
        for run in runs:
            self.assertTrue(run.startswith("python3 -B trusted/scripts/ci/sync_cargo_locks.py --root pr "), run)

    def test_cargo_runs_only_in_the_job_without_a_secret(self):
        jobs = self._jobs()
        sync_job = yaml.safe_dump(jobs["sync"])
        self.assertNotIn("environment", jobs["sync"])
        self.assertNotIn("secrets.", sync_job)
        self.assertNotIn("app-token", sync_job)
        self.assertIn("--export", sync_job)
        push_runs = [s["run"] for s in jobs["push"]["steps"] if "run" in s]
        self.assertEqual(len(push_runs), 2)
        self.assertIn("--import synced --commit", push_runs[0])
        self.assertIn("--push", push_runs[1])
        self.assertEqual(jobs["push"]["needs"], "sync")
        self.assertEqual(jobs["push"]["environment"], "bots")

    def test_the_token_is_minted_after_the_commit_and_only_the_push_step_sees_it(self):
        steps = self._jobs()["push"]["steps"]
        names = [s.get("id") or s.get("run", "") for s in steps]
        commit_at = next(i for i, n in enumerate(names) if "--commit" in n)
        token_at = names.index("app-token")
        push_at = next(i for i, n in enumerate(names) if "--push" in n)
        self.assertLess(commit_at, token_at)
        self.assertLess(token_at, push_at)
        self.assertEqual(push_at, len(steps) - 1)
        users = [i for i, s in enumerate(steps) if "steps.app-token" in yaml.safe_dump(s)]
        self.assertEqual(users, [push_at])
        self.assertEqual(
            steps[push_at]["env"]["ATHANOR_PUSH_TOKEN"], "${{ steps.app-token.outputs.token }}"
        )
        self.assertNotIn("permission-pull-requests", steps[token_at]["with"])


BRANCH = "dependabot/cargo/serde_json-1.0.157"
ROOT_LOCK = _lock_text([("pin-project-lite", "0.2.19", REGISTRY)])
OLD_LOCK = _lock_text([("pin-project-lite", "0.2.17", REGISTRY)])


class CommitAndPushTest(unittest.TestCase):
    def _repo(self, tmp):
        root = pathlib.Path(tmp)
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]
        subprocess.run([*git, "init", "-q"], cwd=root, check=True)
        (root / "fuzz").mkdir()
        (root / "Cargo.lock").write_text(ROOT_LOCK, encoding="utf-8")
        (root / "fuzz" / "Cargo.lock").write_text(OLD_LOCK, encoding="utf-8")
        # A verify.py in the data tree must never be what runs.
        (root / "scripts").mkdir()
        (root / "scripts" / "verify.py").write_text("raise SystemExit('the data tree ran')\n", encoding="utf-8")
        subprocess.run([*git, "add", "."], cwd=root, check=True)
        subprocess.run([*git, "commit", "-q", "-m", "base"], cwd=root, check=True)
        return root, sync._git(root, "rev-parse", "HEAD")

    def _offer(self, tmp, files):
        src = pathlib.Path(tmp) / "synced"
        for path, text in files.items():
            (src / path).parent.mkdir(parents=True, exist_ok=True)
            (src / path).write_text(text, encoding="utf-8")
        return src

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
            sync.commit(["fuzz/Cargo.lock"], root)
            self.assertEqual(sync._git(root, "rev-parse", "HEAD"), base)

    def test_export_copies_the_changed_lockfiles_and_reports_them(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, _ = self._repo(tmp)
            out = pathlib.Path(tmp) / "out"
            output = pathlib.Path(tmp) / "github_output"
            sync.export(["fuzz/Cargo.lock"], root, out, environ={"GITHUB_OUTPUT": str(output)})
            self.assertEqual((out / "fuzz" / "Cargo.lock").read_text(encoding="utf-8"), OLD_LOCK)
            self.assertEqual(output.read_text(encoding="utf-8"), "changed=true\n")
            sync.export([], root, out, environ={"GITHUB_OUTPUT": str(output)})
            self.assertEqual(output.read_text(encoding="utf-8"), "changed=true\nchanged=false\n")

    def test_take_accepts_an_agreeing_lockfile_at_its_path_with_the_trusted_verify(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, _ = self._repo(tmp)
            src = self._offer(tmp, {"fuzz/Cargo.lock": ROOT_LOCK})
            with mock.patch.object(sync, "discover_sub_locks", return_value=["fuzz/Cargo.lock"]):
                self.assertEqual(sync.take(root, src), ["fuzz/Cargo.lock"])
            self.assertEqual((root / "fuzz" / "Cargo.lock").read_text(encoding="utf-8"), ROOT_LOCK)

    def test_take_refuses_any_other_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, _ = self._repo(tmp)
            src = self._offer(tmp, {"fuzz/Cargo.lock": ROOT_LOCK, "scripts/verify.py": "x = 1\n"})
            with mock.patch.object(sync, "discover_sub_locks", return_value=["fuzz/Cargo.lock"]):
                with self.assertRaisesRegex(RuntimeError, "scripts/verify.py: not a sub-workspace lockfile"):
                    sync.take(root, src)

    def test_take_refuses_a_link(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, _ = self._repo(tmp)
            outside = pathlib.Path(tmp) / "outside.lock"
            outside.write_text(ROOT_LOCK, encoding="utf-8")
            src = pathlib.Path(tmp) / "synced"
            (src / "fuzz").mkdir(parents=True)
            (src / "fuzz" / "Cargo.lock").symlink_to(outside)
            with mock.patch.object(sync, "discover_sub_locks", return_value=["fuzz/Cargo.lock"]):
                with self.assertRaisesRegex(RuntimeError, "fuzz/Cargo.lock: not a sub-workspace lockfile"):
                    sync.take(root, src)

    def test_take_refuses_a_lockfile_that_disagrees_with_the_root(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, _ = self._repo(tmp)
            src = self._offer(tmp, {"fuzz/Cargo.lock": _lock_text([("pin-project-lite", "0.2.17", REGISTRY)])})
            with mock.patch.object(sync, "discover_sub_locks", return_value=["fuzz/Cargo.lock"]):
                with self.assertRaisesRegex(RuntimeError, "pin-project-lite"):
                    sync.take(root, src)
            self.assertEqual((root / "fuzz" / "Cargo.lock").read_text(encoding="utf-8"), OLD_LOCK)

    def test_take_refuses_a_crate_neither_the_branch_nor_the_root_holds(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, _ = self._repo(tmp)
            offered = ROOT_LOCK + '\n[[package]]\nname = "evil"\nversion = "1.0.0"\nsource = "git+https://attacker.example/evil#abc"\n'
            src = self._offer(tmp, {"fuzz/Cargo.lock": offered})
            with mock.patch.object(sync, "discover_sub_locks", return_value=["fuzz/Cargo.lock"]):
                with self.assertRaisesRegex(RuntimeError, "evil 1.0.0 .* in neither"):
                    sync.take(root, src)
            self.assertEqual((root / "fuzz" / "Cargo.lock").read_text(encoding="utf-8"), OLD_LOCK)

    def test_take_refuses_a_root_crate_with_another_checksum(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, _ = self._repo(tmp)
            offered = ROOT_LOCK.replace(f'source = "{REGISTRY}"\n', f'source = "{REGISTRY}"\nchecksum = "00"\n')
            src = self._offer(tmp, {"fuzz/Cargo.lock": offered})
            with mock.patch.object(sync, "discover_sub_locks", return_value=["fuzz/Cargo.lock"]):
                with self.assertRaisesRegex(RuntimeError, "pin-project-lite 0.2.19 .* in neither"):
                    sync.take(root, src)

    def test_take_refuses_an_empty_offer(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, _ = self._repo(tmp)
            src = pathlib.Path(tmp) / "synced"
            src.mkdir()
            with self.assertRaisesRegex(RuntimeError, "no lockfile to import"):
                sync.take(root, src)

    def test_a_failed_git_command_names_git_s_reason(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, _ = self._repo(tmp)
            with self.assertRaisesRegex(RuntimeError, r"git rev-parse failed \(128\): \S"):
                sync._git(root, "rev-parse", "--verify", "no-such-ref")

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

    def test_push_leases_the_base_and_keeps_the_token_out_of_argv(self):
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

            printed = []
            with mock.patch.object(sync, "_git", side_effect=fake), mock.patch("builtins.print", printed.append):
                pushed = sync.push(
                    BRANCH, base, root, environ={"ATHANOR_PUSH_TOKEN": "s3cret", "GITHUB_REPOSITORY": "o/r"}
                )
            self.assertTrue(pushed)
            ((args, env),) = calls
            self.assertEqual(
                args,
                (
                    "push",
                    f"--force-with-lease=refs/heads/{BRANCH}:{base}",
                    "https://github.com/o/r.git",
                    f"HEAD:refs/heads/{BRANCH}",
                ),
            )
            self.assertNotIn("s3cret", " ".join(args))
            header = base64.b64encode(b"x-access-token:s3cret").decode()
            self.assertEqual(env["GIT_CONFIG_VALUE_0"], f"AUTHORIZATION: basic {header}")
            self.assertEqual(printed[0], f"::add-mask::{header}")

    def test_the_lease_refuses_a_moved_or_missing_branch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root, base = self._repo(tmp)
            remote = pathlib.Path(tmp) / "remote.git"
            subprocess.run(["git", "init", "-q", "--bare", str(remote)], check=True)
            (root / "fuzz" / "Cargo.lock").write_text("new\n", encoding="utf-8")
            sync.commit(["fuzz/Cargo.lock"], root)
            lease = [f"--force-with-lease=refs/heads/{BRANCH}:{base}", str(remote), f"HEAD:refs/heads/{BRANCH}"]
            with self.assertRaisesRegex(RuntimeError, "git push failed"):
                sync._git(root, "push", *lease)
            sync._git(root, "push", str(remote), f"HEAD:refs/heads/{BRANCH}")
            moved = sync._git(root, "rev-parse", "HEAD")
            with self.assertRaisesRegex(RuntimeError, "git push failed"):
                sync._git(root, "push", lease[0], lease[1], f"{base}:refs/heads/{BRANCH}")
            sync._git(root, "push", "--force", str(remote), f"{base}:refs/heads/{BRANCH}")
            self.assertNotEqual(moved, base)
            sync._git(root, "push", *lease)
            self.assertEqual(
                subprocess.run(
                    ["git", "rev-parse", f"refs/heads/{BRANCH}"], cwd=remote, capture_output=True, text=True
                ).stdout.strip(),
                sync._git(root, "rev-parse", "HEAD"),
            )

    def test_main_syncs_the_tree_given_as_root(self):
        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(sync, "sync_all", return_value=[]) as sync_all:
                self.assertEqual(sync.main(["--root", tmp, "--commit"]), 0)
            sync_all.assert_called_once_with(pathlib.Path(tmp).resolve())

    def test_main_import_takes_instead_of_syncing(self):
        with tempfile.TemporaryDirectory() as tmp:
            with (
                mock.patch.object(sync, "sync_all") as sync_all,
                mock.patch.object(sync, "take", return_value=[]) as take,
            ):
                self.assertEqual(sync.main(["--root", tmp, "--import", tmp, "--commit"]), 0)
            sync_all.assert_not_called()
            take.assert_called_once()

    def test_main_push_needs_base(self):
        with self.assertRaises(SystemExit):
            sync.main(["--push", BRANCH])


if __name__ == "__main__":
    unittest.main()
