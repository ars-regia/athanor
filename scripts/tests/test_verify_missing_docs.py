"""Unit tests of the missing-docs check of `verify.py` (#1722):
`--force-warn missing_docs` is counted per library crate once per primary span,
the budget only goes down, new `allow(missing_docs)` / `expect(missing_docs)` sites
fail, and the check passes on `iso-v0`."""

import importlib.util
import json
import os
import pathlib
import subprocess
import tempfile
import unittest
from unittest import mock

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "verify.py"
spec = importlib.util.spec_from_file_location("verify", SCRIPT)
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)

SHELLD = "path+file:///repo/forge/specs/athanor-shelld/athanor-shelld-1.0.0#athanor-shelld@1.0.0"
UNIT = "path+file:///repo/system/athanor-unit#1.0.0"
VENDORED = "path+file:///repo/system/athanor-sal/vendor/accesskit_atspi_common#0.21.0"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index#zbus@6.2.1"

FINISHED = json.dumps({"reason": "build-finished", "success": True})


def hit(package, line, file="src/lib.rs", lint="missing_docs"):
    return json.dumps({
        "reason": "compiler-message",
        "package_id": package,
        "message": {
            "code": {"code": lint},
            "spans": [{"file_name": file, "line_start": line, "column_start": 1, "is_primary": True}],
        },
    })


def artifact(package):
    return json.dumps({"reason": "compiler-artifact", "package_id": package})


class CountsTest(unittest.TestCase):
    def test_each_primary_span_counts_once_per_crate(self):
        lines = [
            "   Compiling athanor-unit",
            hit(UNIT, 10),
            hit(UNIT, 10),  # duplicate primary span
            hit(UNIT, 20),
            hit(UNIT, 30, lint="dead_code"),  # unrelated lint
            artifact(SHELLD),
            hit(VENDORED, 1),
            hit(REGISTRY, 1),
            FINISHED,
        ]
        self.assertEqual(verify.missing_docs_counts(lines), ({"athanor-unit": 2, "athanor-shelld": 0}, []))

    def test_unfinished_or_failed_run_fails(self):
        failed = json.dumps({"reason": "build-finished", "success": False})
        self.assertEqual(len(verify.missing_docs_counts([artifact(UNIT), FINISHED, failed])[1]), 1)
        self.assertEqual(len(verify.missing_docs_counts([artifact(UNIT)])[1]), 1)


class BudgetTest(unittest.TestCase):
    def test_over_budget_undocumented_public_item_fails(self):
        with (
            mock.patch.dict(os.environ, {verify.MISSING_DOCS_CARGO: "cargo"}),
            mock.patch.object(verify, "BASE_REF", None),
            mock.patch.object(verify, "missing_docs_budget", return_value={"athanor-unit": 1}),
            mock.patch.object(verify, "workspace_lib_crates", return_value={"athanor-unit": verify.ROOT / "system/athanor-unit"}),
            mock.patch.object(verify, "implicit_panic_configs", return_value=[]),
            mock.patch.object(verify, "missing_docs_allows", return_value=[]),
            mock.patch.object(verify.subprocess, "run") as run,
        ):
            def side_effect(args, **kw):
                if "ls-files" in args:
                    return subprocess.CompletedProcess(args, 0, stdout="", stderr="")
                stdout = "\n".join([hit(UNIT, 10), hit(UNIT, 20), FINISHED]) + "\n"
                return subprocess.CompletedProcess(args, 0, stdout=stdout, stderr="")

            run.side_effect = side_effect
            res = verify.check_missing_docs()
        self.assertEqual(len(res.problems), 1)
        self.assertIn("athanor-unit: 2 missing_docs warnings over the budget of 1", res.problems[0])

    def test_under_budget_unlisted_and_unbuilt_crates_fail(self):
        problems, notes = verify.missing_docs_problems(
            {"a": 3, "b": 1, "c": 0, "new": 2},
            {"a": 2, "b": 4, "c": 0, "gone": 1},
        )
        self.assertEqual([p.split(":")[0] for p in problems], ["a", "b", "gone", "new"])
        self.assertIn("lower its line in scripts/ci/missing-docs.txt to 1", problems[1])
        self.assertEqual(notes, [])

    def test_committed_budget_and_iso_v0_check_pass(self):
        budget = verify.missing_docs_budget((verify.ROOT / verify.MISSING_DOCS_BUDGET).read_text())
        self.assertIn("athanor-unit", budget)
        with (
            mock.patch.dict(os.environ, {verify.MISSING_DOCS_CARGO: ""}),
            mock.patch.object(verify, "BASE_REF", "origin/iso-v0"),
        ):
            res = verify.check_missing_docs()
        self.assertEqual(res.problems, [])
        self.assertEqual(len(res.notes), 1)


class AllowAndConfigTest(unittest.TestCase):
    def test_new_allow_missing_docs_fails_and_comments_ignored(self):
        files = {
            "system/a/src/lib.rs": "#[allow(missing_docs)]\npub fn f() {}\n",
            "system/b/src/lib.rs": "#![expect(dead_code, missing_docs)]\npub fn g() {}\n",
            "system/c/src/lib.rs": '// #[allow(missing_docs)]\nconst S: &str = "#[allow(missing_docs)]";\n',
            "system/vendor/v/src/lib.rs": "#[allow(missing_docs)]\npub fn v() {}\n",
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            for path, text in files.items():
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text(text)
            with mock.patch.object(verify, "MISSING_DOCS_ALLOW", {}):
                found = verify.missing_docs_allows(root, list(files))
        self.assertEqual([f.split(":")[0] for f in found], ["system/a/src/lib.rs", "system/b/src/lib.rs"])

    def test_clippy_forces_missing_docs_and_drops_rustflags(self):
        calls, real = [], subprocess.run

        def run(args, **kw):
            if "clippy" not in args:
                return real(args, **kw)
            calls.append((args, kw["env"]))
            return subprocess.CompletedProcess(args, 0, stdout=FINISHED + "\n", stderr="")

        dropped = {"RUSTFLAGS": "-A missing_docs", "CARGO_ENCODED_RUSTFLAGS": "-Awarnings"}
        with (
            mock.patch.dict(os.environ, {verify.MISSING_DOCS_CARGO: "cargo", **dropped}),
            mock.patch.object(verify, "BASE_REF", None),
            mock.patch.object(verify.subprocess, "run", side_effect=run),
        ):
            verify.check_missing_docs()
        self.assertEqual(len(calls), len(verify.MISSING_DOCS_RUNS))
        for args, env in calls:
            lints = args[args.index("--") + 1:]
            self.assertEqual(lints, ["--force-warn", "missing_docs"])
            self.assertEqual(sorted(dropped.keys() & env.keys()), [])


class BaseTest(unittest.TestCase):
    def test_budget_raises_and_drops_fail_against_base(self):
        self.assertEqual(
            [p.split(":")[0] for p in verify.missing_docs_raises({"a": 3, "b": 1}, {"a": 2, "b": 4})],
            ["a"],
        )
        self.assertEqual(
            [p.split(":")[0] for p in verify.missing_docs_dropped({"a": 2}, {"a": 2, "b": 4}, {"a", "b"})],
            ["b"],
        )
        self.assertEqual(
            verify.missing_docs_dropped({"a": 2}, {"a": 2, "gone": 4}, {"a"}),
            [],
        )

    def test_only_library_workspace_crates_are_required(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            (root / "Cargo.toml").write_text('[workspace]\nmembers = ["lib_crate", "bin_crate"]\n')
            (root / "lib_crate/src").mkdir(parents=True)
            (root / "lib_crate/Cargo.toml").write_text('[package]\nname = "lib_crate"\n')
            (root / "lib_crate/src/lib.rs").write_text("")
            (root / "bin_crate/src").mkdir(parents=True)
            (root / "bin_crate/Cargo.toml").write_text('[package]\nname = "bin_crate"\n')
            (root / "bin_crate/src/main.rs").write_text("fn main() {}\n")
            libs = verify.workspace_lib_crates(root)
        self.assertEqual(set(libs), {"lib_crate"})
        self.assertEqual(verify.missing_docs_unlisted({"lib_crate": 0}, libs), [])
        self.assertEqual(
            [p.split(":")[0] for p in verify.missing_docs_unlisted({}, libs)],
            ["lib_crate"],
        )
