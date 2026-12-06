"""Unit tests of the runtime-reads check in scripts/verify.py (#1725)
(python3 -B -m unittest discover -s scripts/tests -v)."""

import importlib.util
import pathlib
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "verify.py"
spec = importlib.util.spec_from_file_location("verify", SCRIPT)
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)


def problems(files):
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        for path, text in files.items():
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_text(text)
        return verify.runtime_read_problems(root)


class RuntimeReadsTest(unittest.TestCase):
    def test_missing_requires_on_owning_package_fails(self):
        found = problems(
            {
                "forge/config/runtime-reads.toml": (
                    "schema = 1\n"
                    "[owners]\n"
                    '"/usr/share/athanor/calmo/theme.json" = "athanor-calmo"\n'
                    "[reads]\n"
                    'athanor-sample = ["/usr/share/athanor/calmo/theme.json"]\n'
                ),
                "forge/specs/athanor-sample/athanor-sample.spec": (
                    "Name: athanor-sample\n"
                    "Requires: systemd\n"
                ),
            }
        )
        self.assertEqual(len(found), 1, found)
        self.assertIn("athanor-sample.spec", found[0])
        self.assertIn("Requires: athanor-calmo", found[0])

    def test_declared_requires_passes(self):
        found = problems(
            {
                "forge/config/runtime-reads.toml": (
                    "schema = 1\n"
                    "[owners]\n"
                    '"/usr/share/athanor/calmo" = "athanor-calmo"\n'
                    "[reads]\n"
                    'athanor-sample = ["/usr/share/athanor/calmo/theme.json"]\n'
                ),
                "forge/specs/athanor-sample/athanor-sample.spec": (
                    "Name: athanor-sample\n"
                    "Requires: athanor-calmo >= 1.0.0\n"
                ),
            }
        )
        self.assertEqual(found, [])

    def test_self_owned_path_needs_no_self_requires(self):
        found = problems(
            {
                "forge/config/runtime-reads.toml": (
                    "schema = 1\n"
                    "[owners]\n"
                    '"/usr/share/athanor/sample/data.toml" = "athanor-sample"\n'
                    "[reads]\n"
                    'athanor-sample = ["/usr/share/athanor/sample/data.toml"]\n'
                ),
                "forge/specs/athanor-sample/athanor-sample.spec": "Name: athanor-sample\n",
            }
        )
        self.assertEqual(found, [])

    def test_unowned_rust_constant_fails_and_tests_are_ignored(self):
        base_cfg = (
            "schema = 1\n"
            "[owners]\n"
            "[reads]\n"
        )
        found = problems(
            {
                "forge/config/runtime-reads.toml": base_cfg,
                "system/foo/src/lib.rs": 'pub const DATA: &str = "/usr/share/athanor/foo.json";\n',
            }
        )
        self.assertEqual(len(found), 1, found)
        self.assertIn("system/foo/src/lib.rs:1", found[0])
        self.assertIn("/usr/share/athanor/foo.json", found[0])

        ignored = problems(
            {
                "forge/config/runtime-reads.toml": base_cfg,
                "system/foo/src/lib.rs": (
                    '// "/usr/share/athanor/comment.json"\n'
                    "#[cfg(test)]\n"
                    "mod tests {\n"
                    '    const T: &str = "/usr/share/athanor/test.json";\n'
                    "}\n"
                ),
                "system/foo/tests/it.rs": 'const IT: &str = "/usr/share/athanor/it.json";\n',
            }
        )
        self.assertEqual(ignored, [])

    def test_unknown_path_or_missing_config_is_reported(self):
        self.assertIn("missing", problems({})[0])
        found = problems(
            {
                "forge/config/runtime-reads.toml": (
                    "schema = 1\n"
                    "[owners]\n"
                    "[reads]\n"
                    'athanor-sample = ["/usr/share/athanor/unknown.json"]\n'
                ),
                "forge/specs/athanor-sample/athanor-sample.spec": "Name: athanor-sample\n",
            }
        )
        self.assertEqual(len(found), 1, found)
        self.assertIn("no owner in [owners]", found[0])


class RepositoryTest(unittest.TestCase):
    def test_repository_passes_and_athanor_idle_is_not_reported(self):
        found = verify.runtime_read_problems(verify.ROOT)
        self.assertEqual(found, [])


if __name__ == "__main__":
    unittest.main()
