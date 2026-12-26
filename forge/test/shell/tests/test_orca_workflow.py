"""Every Orca transcript in golden/orca/ is compared by a step of the shell workflow (#954)
(python3 -B -m unittest discover -s forge/test/shell/tests -v)."""

import re
import unittest
from pathlib import Path

import yaml

SHELL = Path(__file__).resolve().parent.parent
ROOT = SHELL.parent.parent.parent
WORKFLOW = ROOT / ".github/workflows/shell-surfaces.yml"
STEP = re.compile(r"bash forge/test/shell/rig\.sh orca ([a-z-]+)( it)?")


MATRIX = re.compile(r'"\$\{\{ matrix\.([a-z]+) \}\}"')


def compared(workflow):
    """The transcripts the workflow's steps compare, by file name: `rig.sh orca <surface> [it]`
    compares golden/orca/orca-<surface>[-it].txt; a surface `"${{ matrix.<key> }}"` stands for
    each value of the job's matrix key."""
    names = set()
    for job in workflow["jobs"].values():
        matrix = job.get("strategy", {}).get("matrix", {})
        for step in job.get("steps", []):
            run = step.get("run", "").strip()
            key = MATRIX.search(run)
            runs = [MATRIX.sub(value, run) for value in matrix[key[1]]] if key else [run]
            for run in runs:
                match = STEP.fullmatch(run)
                if match:
                    names.add(f"orca-{match[1]}{'-it' if match[2] else ''}.txt")
    return names


class EveryTranscriptHasAStep(unittest.TestCase):
    def test_each_transcript_is_compared_in_the_shell_workflow(self):
        transcripts = {path.name for path in (SHELL / "golden/orca").glob("*.txt")}
        self.assertTrue(transcripts)
        steps = compared(yaml.safe_load(WORKFLOW.read_text(encoding="utf-8")))
        self.assertEqual(
            sorted(transcripts - steps),
            [],
            "transcripts no step of shell-surfaces.yml compares",
        )
        self.assertEqual(
            sorted(steps - transcripts), [], "steps that compare no transcript"
        )


class DockAndLauncherWalksAlwaysRun(unittest.TestCase):
    def test_dock_and_launcher_steps_always_run(self):
        workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
        found = []
        for job in workflow["jobs"].values():
            for step in job.get("steps", []):
                match = STEP.fullmatch(step.get("run", "").strip())
                if match and match[1] in ("dock", "launcher"):
                    found.append(match[0])
                    with self.subTest(step=match[0]):
                        self.assertNotIn("if", step)
        self.assertEqual(len(found), 4, found)


class TheToolkitIsTested(unittest.TestCase):
    def test_one_job_always_runs_the_whole_recipe(self):
        # build-toolkit-bins runs no check, so the jobs that use it lean on this one.
        jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]
        whole = "bash forge/test/shell/rig.sh build-toolkit"
        optional = {"if", "continue-on-error"}
        found = [
            name
            for name, job in jobs.items()
            if job.get("needs") == "lint" and not optional & job.keys()
            for step in job.get("steps", [])
            if step.get("run", "").strip() == whole and not optional & step.keys()
        ]
        self.assertEqual(found, ["toolkit-clipboard"])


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
