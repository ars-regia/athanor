"""Unit tests of the openat2 check in scripts/verify.py
(python3 -B -m unittest discover -s scripts/tests -v)."""

import importlib.util
import pathlib
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "verify.py"
spec = importlib.util.spec_from_file_location("verify", SCRIPT)
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)

STYLE = {
    "system/athanor-style/Cargo.toml": '[package]\nname = "athanor-style"\n',
    "system/athanor-style/src/home.rs": "fn beneath() { openat2(folder, path, how); }\n",
}
MANIFEST = '[package]\nname = "d"\n[dependencies]\nathanor-style = { path = "../s" }\n'


def problems(main, lines, dropins=None):
    """`dropins` maps a path under forge/specs/d to the text of the drop-in there."""
    files = {**STYLE, "system/d/Cargo.toml": MANIFEST, "system/d/src/main.rs": main}
    files |= {f"forge/specs/d/{name}": text for name, text in (dropins or {}).items()}
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        for name, text in files.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text)
        unit = f"[Service]\nExecStart=/usr/bin/d\n{lines}\n"
        return verify.openat2_problems(root, {"d.service": unit})


class Openat2Test(unittest.TestCase):
    def test_a_program_that_calls_it_under_the_restriction_is_reported(self):
        for main in (
            "openat2(folder, path, how)",
            "Home::open()",
            "LazyLock::new(Home::open)",
            "dirs::own_dir_beneath(a, b)",
        ):
            for value in ("yes", "true", "1"):
                with self.subTest(main=main, value=value):
                    found = problems(main, f"RestrictSUIDSGID={value}")
                    self.assertEqual(len(found), 1, found)
                    self.assertIn("system/d/src/main.rs:1", found[0])

    def test_a_unit_without_it_or_a_program_that_only_links_the_crate_passes(self):
        self.assertEqual(problems("Home::open()", "RestrictRealtime=yes"), [])
        self.assertEqual(problems("Home::open()", "RestrictSUIDSGID=no"), [])
        self.assertEqual(problems("fn main() {}", "RestrictSUIDSGID=yes"), [])

    def test_the_last_line_counts_a_drop_ins_included(self):
        on, off = "RestrictSUIDSGID=yes", "RestrictSUIDSGID=no"
        for directory in ("d.service.d", "service.d"):
            path = f"systemd/user/{directory}/x.conf"
            with self.subTest(directory=directory):
                self.assertEqual(problems("Home::open()", on, {path: off}), [])
                self.assertEqual(len(problems("Home::open()", off, {path: on})), 1)

    def test_a_program_that_a_drop_in_starts_counts(self):
        files = {**STYLE, "system/d/Cargo.toml": MANIFEST}
        files["system/d/src/main.rs"] = "Home::open()"
        files["forge/specs/d/systemd/user/e.service.d/x.conf"] = (
            "[Service]\nExecStartPre=/usr/bin/d\n"
        )
        unit = "[Service]\nExecStart=/usr/bin/e\nRestrictSUIDSGID=yes\n"
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            for name, text in files.items():
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_text(text)
            found = verify.openat2_problems(root, {"e.service": unit})
        self.assertEqual(len(found), 1, found)


if __name__ == "__main__":
    unittest.main()
