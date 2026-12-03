"""Unit tests of the workspace-deps check in scripts/verify.py
(python3 -B -m unittest discover -s scripts/tests -v)."""

import importlib.util
import pathlib
import tempfile
import unittest
from unittest import mock

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "verify.py"
spec = importlib.util.spec_from_file_location("verify", SCRIPT)
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)

ROOT = (
    '[workspace]\nmembers = ["a"]\n\n[workspace.dependencies]\n'
    'tokio = { version = "1.54.1", default-features = false }\nanyhow = "1"\n'
)


def problems(files, exceptions=None):
    with tempfile.TemporaryDirectory() as d, mock.patch.object(
        verify, "OWN_VERSIONS", exceptions or {}
    ):
        root = pathlib.Path(d)
        for path, text in files.items():
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_text(text)
        return verify.workspace_dep_problems(root)


def member(deps, table="dependencies"):
    return f'[package]\nname = "a"\n\n[{table}]\n{deps}\n'


class WorkspaceDepProblemsTest(unittest.TestCase):
    def test_a_direct_version_of_a_workspace_crate_fails(self):
        # The line of #1686 that #1713 found.
        found = problems(
            {
                "Cargo.toml": ROOT,
                "a/Cargo.toml": member(
                    'tokio = { version = "1.54.1", default-features = false, features = ["time"] }'
                ),
            }
        )
        self.assertEqual(len(found), 1, found)
        self.assertTrue(
            found[0].startswith("a/Cargo.toml: [dependencies] tokio"), found[0]
        )

    def test_a_bare_version_string_fails(self):
        found = problems(
            {"Cargo.toml": ROOT, "a/Cargo.toml": member('anyhow = "1.0.100"')}
        )
        self.assertEqual(len(found), 1, found)

    def test_every_table_counts_and_a_renamed_crate_by_its_package(self):
        for deps, table in [
            ('anyhow = "1"', "dev-dependencies"),
            ('anyhow = "1"', "build-dependencies"),
            ('anyhow = "1"', "dev_dependencies"),
            ('anyhow = "1"', 'target."cfg(unix)".dependencies'),
            ('rt = { package = "tokio", version = "1" }', "dependencies"),
        ]:
            found = problems({"Cargo.toml": ROOT, "a/Cargo.toml": member(deps, table)})
            self.assertEqual(len(found), 1, (table, deps, found))

    def test_inheritance_and_crates_outside_the_workspace_pass(self):
        deps = (
            'tokio = { workspace = true, features = ["time"] }\n'
            "anyhow.workspace = true\n"
            'serde = "1"\n'
            'smithay = { git = "https://example.org/smithay", rev = "0" }'
        )
        self.assertEqual(
            problems({"Cargo.toml": ROOT, "a/Cargo.toml": member(deps)}), []
        )

    def test_a_vendored_crate_is_left_alone(self):
        root = ROOT.replace('["a"]', '["a", "a/vendor/dep"]')
        files = {
            "Cargo.toml": root,
            "a/Cargo.toml": member("anyhow = { workspace = true }"),
            "a/vendor/dep/Cargo.toml": member('anyhow = "1"'),
        }
        self.assertEqual(problems(files), [])

    def test_the_toolkit_s_build_writes_its_versions_but_not_its_tests(self):
        toolkit = verify.TOOLKIT
        root = ROOT.replace('["a"]', f'["{toolkit}"]')
        built = member('anyhow = "1"') + '\n[build-dependencies]\ntokio = "1"\n'
        self.assertEqual(
            problems({"Cargo.toml": root, f"{toolkit}/Cargo.toml": built}), []
        )
        tested = member('anyhow = "1"', "dev-dependencies")
        self.assertEqual(
            len(problems({"Cargo.toml": root, f"{toolkit}/Cargo.toml": tested})), 1
        )

    def test_a_missing_or_malformed_manifest_is_reported_not_raised(self):
        self.assertIn("cannot be read", problems({"Cargo.toml": ROOT})[0])
        found = problems({"Cargo.toml": ROOT, "a/Cargo.toml": "[package"})
        self.assertIn("a/Cargo.toml: not valid TOML", found[0])
        self.assertIn(
            "workspace and its members cannot be read",
            problems({"Cargo.toml": "[package]\n"})[0],
        )

    def test_a_crate_reached_by_a_path_dependency_is_a_member_too(self):
        # As system/athanor-style is: no line of `members` names it, cargo makes it one.
        files = {
            "Cargo.toml": ROOT,
            "a/Cargo.toml": member('style = { path = "../style" }'),
            "style/Cargo.toml": member('tokio = { version = "1", features = ["full"] }'),
        }
        found = problems(files)
        self.assertEqual(len(found), 1, found)
        self.assertTrue(found[0].startswith("style/Cargo.toml: [dependencies] tokio"), found[0])
        files["Cargo.toml"] = ROOT.replace("[workspace]\n", '[workspace]\nexclude = ["style"]\n')
        self.assertEqual(problems(files), [])


class OwnVersionsTest(unittest.TestCase):
    EXCEPTION = {"a/Cargo.toml": {"anyhow": ("another major version", "#1130")}}

    def test_a_listed_own_version_passes(self):
        files = {"Cargo.toml": ROOT, "a/Cargo.toml": member('anyhow = "0.9"')}
        self.assertEqual(problems(files, self.EXCEPTION), [])

    def test_an_entry_that_matches_no_own_version_fails(self):
        files = {"Cargo.toml": ROOT, "a/Cargo.toml": member("anyhow = { workspace = true }")}
        found = problems(files, self.EXCEPTION)
        self.assertEqual(len(found), 1, found)
        self.assertIn("OWN_VERSIONS: a/Cargo.toml anyhow", found[0])

    def test_an_entry_covers_its_dependency_alone(self):
        files = {"Cargo.toml": ROOT, "a/Cargo.toml": member('anyhow = "0.9"\ntokio = "1"')}
        found = problems(files, self.EXCEPTION)
        self.assertEqual(len(found), 1, found)
        self.assertIn("tokio", found[0])

    def test_every_entry_names_a_reason_and_a_reference(self):
        for where, names in verify.OWN_VERSIONS.items():
            for name, (reason, reference) in names.items():
                self.assertTrue(reason, (where, name))
                self.assertRegex(reference, r"^(#\d+|ADR-\d{4})$", (where, name))


class RepositoryTest(unittest.TestCase):
    def test_the_repository_passes(self):
        self.assertEqual(verify.workspace_dep_problems(verify.ROOT), [])


if __name__ == "__main__":
    unittest.main()
