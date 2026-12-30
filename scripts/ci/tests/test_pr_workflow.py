"""pr.yml keeps the shape doc_pipeline.md PL3 requires of its one required check, `gate`."""

import importlib.util
import pathlib
import posixpath
import re
import subprocess
import tomllib
import unittest

import yaml

ROOT = pathlib.Path(__file__).resolve().parents[3]
PR = ROOT / ".github" / "workflows" / "pr.yml"
SHELL = ROOT / ".github" / "workflows" / "shell-surfaces.yml"
AUDIT = ROOT / ".github" / "workflows" / "rust-security-audit.yml"
MAINTENANCE = ROOT / ".github" / "workflows" / "maintenance.yml"

spec = importlib.util.spec_from_file_location("changes", ROOT / "scripts/ci/changes.py")
changes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(changes)


ADR_0146 = ROOT / "docs" / "decisions" / "0146-merge-queue-builds-the-specs-only.md"


def needs(job):
    value = job.get("needs", [])
    return [value] if isinstance(value, str) else value


class QueueBuildsTest(unittest.TestCase):
    def test_adr_0146_names_the_builds_the_queue_skips(self):
        # The decision record states which builds the merge_group run leaves out; it must say what
        # changes.py does, and every skip must cite a decision record that exists.
        text = ADR_0146.read_text()
        found = re.search(r"^Not built in the queue: (.+)\.$", text, re.M)
        self.assertIsNotNone(found, "ADR-0146 has no 'Not built in the queue:' line")
        stated = {name.strip() for name in found.group(1).split(",")}
        self.assertEqual(stated, set(changes.QUEUE_SKIPS))
        for area, adr in changes.QUEUE_SKIPS.items():
            number = adr.removeprefix("ADR-")
            self.assertTrue(list((ROOT / "docs" / "decisions").glob(f"{number}-*.md")), area)

    def test_only_the_pull_request_builds_what_the_queue_skips(self):
        for area in changes.QUEUE_SKIPS:
            self.assertIn(area, changes.BUILDS)
            self.assertIn(area, self.jobs_selected_by_changes(), area)

    def jobs_selected_by_changes(self):
        jobs = yaml.safe_load(PR.read_text())["jobs"]
        return {
            name
            for name, job in jobs.items()
            if f"changes.outputs.changes).{name}" in str(job.get("if", ""))
        }


class GateShapeTest(unittest.TestCase):
    def setUp(self):
        self.workflow = yaml.safe_load(PR.read_text())
        self.jobs = self.workflow["jobs"]

    def test_triggers_have_no_path_filter(self):
        # PyYAML reads the key `on` as True.
        triggers = self.workflow[True]
        self.assertEqual(set(triggers), {"pull_request", "merge_group"})
        for trigger in triggers.values():
            self.assertFalse(trigger and ({"paths", "paths-ignore"} & set(trigger)))

    def test_gate_needs_every_job_that_does_not_follow_it(self):
        after_gate = {name for name, job in self.jobs.items() if "gate" in needs(job)}
        expected = set(self.jobs) - {"gate"} - after_gate
        self.assertEqual(set(needs(self.jobs["gate"])), expected)

    def test_gate_always_runs_and_keeps_its_name(self):
        gate = self.jobs["gate"]
        self.assertEqual(gate["if"], "${{ always() }}")
        self.assertNotIn("name", gate)

    def test_check_jobs_always_run_and_wait_for_nothing(self):
        # gate.py treats `skipped` as a pass: a check job with an `if:` or a `needs:` could be skipped.
        checks = [name for name in self.jobs if name.startswith("check-")]
        self.assertTrue(checks)
        for name in checks:
            with self.subTest(job=name):
                self.assertNotIn("if", self.jobs[name])
                self.assertNotIn("needs", self.jobs[name])

    def test_every_build_job_is_named_after_its_area(self):
        build_jobs = {name for name in self.jobs if not name.startswith("check-")} - {"changes", "gate"}
        self.assertLessEqual(build_jobs, set(changes.AREAS))
        for name in build_jobs:
            with self.subTest(job=name):
                self.assertEqual(
                    self.jobs[name]["if"],
                    f"${{{{ fromJSON(needs.changes.outputs.changes).{name} }}}}",
                )


class ShellAreaTest(unittest.TestCase):
    """shell-surfaces.yml runs on a push for the paths that select it on a pull request."""

    def test_push_filter_matches_the_shell_area(self):
        workflow = yaml.safe_load(SHELL.read_text())
        triggers = workflow[True]
        self.assertNotIn("pull_request", triggers)
        self.assertIn("workflow_call", triggers)
        glob = "/" + "*" * 2
        as_area = {p[: -len(glob) + 1] if p.endswith(glob) else p for p in triggers["push"]["paths"]}
        self.assertEqual(as_area, set(changes.AREAS["shell"]))

    def test_every_crate_the_rig_builds_is_in_the_shell_area(self):
        # Each `-p <crate>` of rig.sh, and every crate it reaches by a path dependency, is under
        # a prefix of the area: otherwise a change to it alone runs no rig job (#1481).
        listed = ["git", "-C", str(ROOT), "ls-files", "*Cargo.toml"]
        crates = {}
        for manifest in subprocess.run(listed, capture_output=True, text=True, check=True).stdout.split():
            package = tomllib.loads((ROOT / manifest).read_text()).get("package")
            if package:
                crates[package["name"]] = posixpath.dirname(manifest)
        rig = (ROOT / "forge/test/shell/rig.sh").read_text()
        built = set(re.findall(r"""(?:^|[\s"'])-p[ =](athanor-[a-z0-9-]+)""", rig))
        self.assertIn("athanor-settings", built)
        # restart-e2e names its crates in the loop around one `-p "athanor-$program"`.
        loops = re.findall(r'for program in ([a-z0-9 -]+); do\n.* -p "athanor-\$program"', rig)
        built |= {f"athanor-{name}" for names in loops for name in names.split()}
        self.assertEqual(len(loops), len(re.findall(r'-p[ =]"?athanor-\$', rig)))
        todo, reached = [crates[name] for name in built], set()
        while todo:
            crate = todo.pop()
            if crate in reached:
                continue
            reached.add(crate)
            manifest = tomllib.loads((ROOT / crate / "Cargo.toml").read_text())
            for table in [manifest, *manifest.get("target", {}).values()]:
                for kind in ("dependencies", "dev-dependencies", "build-dependencies"):
                    for dep in table.get(kind, {}).values():
                        if isinstance(dep, dict) and "path" in dep:
                            todo.append(posixpath.normpath(posixpath.join(crate, dep["path"])))
        shell = changes.AREAS["shell"]
        self.assertEqual(sorted(c for c in reached if not any(f"{c}/".startswith(p) for p in shell)), [])

    def test_lock_e2e_runs_in_shell_surfaces_and_reports_to_alert(self):
        jobs = yaml.safe_load(SHELL.read_text())["jobs"]
        lock_job = jobs["lock"]
        runs = [step.get("run", "") for step in lock_job["steps"]]
        self.assertTrue(any("rig.sh lock-e2e" in cmd for cmd in runs))
        self.assertIn("lock", needs(jobs["alert"]))


class RustAuditTest(unittest.TestCase):
    """The Rust audit runs on a pull request only through pr.yml, when its area is selected,
    and on a push to iso-v0 only for the paths of the same area."""

    def test_no_pull_request_trigger_of_its_own(self):
        triggers = yaml.safe_load(AUDIT.read_text())[True]
        self.assertEqual(set(triggers), {"workflow_call", "push"})
        job = yaml.safe_load(PR.read_text())["jobs"]["rust_audit"]
        self.assertEqual(job["uses"], "./.github/workflows/rust-security-audit.yml")

    def test_maintenance_runs_it_daily_and_alerts(self):
        jobs = yaml.safe_load(MAINTENANCE.read_text())["jobs"]
        self.assertEqual(jobs["rust-advisories"]["uses"], "./.github/workflows/rust-security-audit.yml")
        alert = jobs["alert"]
        # The hours-long mutants job has an alert job of its own, so the first one does not wait for it.
        alert_mutants = jobs["alert-mutants"]
        self.assertEqual(set(alert["needs"]), set(jobs) - {"alert", "alert-mutants", "mutants"})
        self.assertEqual(set(alert_mutants["needs"]), {"mutants"})
        for job in (alert, alert_mutants):
            self.assertIn("always()", job["if"])
            self.assertIn("github.event_name == 'schedule'", job["if"])
        writers = {n for n, j in jobs.items() if j.get("permissions", {}).get("issues") == "write"}
        self.assertEqual(writers, {"alert", "alert-mutants"})

    def test_push_filter_matches_the_rust_audit_area(self):
        push = yaml.safe_load(AUDIT.read_text())[True]["push"]
        self.assertEqual(push["branches"], ["iso-v0"])
        any_dir = "*" * 2

        def as_area(path):
            if path.endswith("/" + any_dir):
                return path[: -len(any_dir)]
            if path.startswith(any_dir):
                return path[len(any_dir) - 1 :]
            return path

        self.assertEqual({as_area(p) for p in push["paths"]}, set(changes.AREAS["rust_audit"]))

    def test_only_a_push_to_iso_v0_saves_the_audit_cache(self):
        steps = yaml.safe_load(AUDIT.read_text())["jobs"]["security-audit"]["steps"]
        caches = [s for s in steps if s.get("uses", "").startswith("Swatinem/rust-cache@")]
        self.assertEqual(len(caches), 1)
        self.assertEqual(
            caches[0]["with"].get("save-if"),
            "${{ github.event_name == 'push' && github.ref == 'refs/heads/iso-v0' }}",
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
