"""Unit tests of forge/scripts/check_icon_names.py: the -symbolic names of the Rust sources
against the Adwaita chain (#1604), on fixture trees."""

import importlib.util
import pathlib
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "check_icon_names.py"
spec = importlib.util.spec_from_file_location("check_icon_names", SCRIPT)
icons = importlib.util.module_from_spec(spec)
spec.loader.exec_module(icons)


INDEX = "[Icon Theme]\nInherits=%s\nDirectories=%s\n"


def tree(base, files):
    for name, text in files.items():
        path = pathlib.Path(base) / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


class Problems(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.src = pathlib.Path(self._tmp.name) / "src"
        self.icons = pathlib.Path(self._tmp.name) / "icons"
        tree(
            self.icons,
            {
                "Adwaita/index.theme": INDEX % ("AdwaitaLegacy,hicolor", "symbolic")
                + "[symbolic]\nSize=16\nType=Scalable\n",
                "Adwaita/symbolic/a-symbolic.svg": "x",
                "Adwaita/unlisted/u-symbolic.svg": "x",
                "AdwaitaLegacy/index.theme": INDEX % ("hicolor", "legacy")
                + "[legacy]\nSize=16\nType=Scalable\n",
                "AdwaitaLegacy/legacy/b-symbolic.png": "x",
                "hicolor/index.theme": INDEX % ("", "scalable")
                + "[scalable]\nSize=16\nType=Scalable\n",
                "hicolor/scalable/c-symbolic.svg": "x",
                "Cosmic/index.theme": INDEX % ("", "scalable")
                + "[scalable]\nSize=16\nType=Scalable\n",
                "Cosmic/scalable/d-symbolic.svg": "x",
            },
        )

    def run_check(self, source):
        tree(
            self.src,
            {"system/x/main.rs": source, "forge/specs/y/lib.rs": 'f("a-symbolic");'},
        )
        return icons.problems(self.src, [self.icons])

    def test_names_resolve_in_adwaita_legacy_and_hicolor(self):
        self.assertEqual(
            self.run_check('f("a-symbolic"); f("b-symbolic"); f("c-symbolic");'), []
        )

    def test_a_name_only_in_cosmic_is_reported(self):
        found = self.run_check('f("a-symbolic"); f("d-symbolic");')
        self.assertEqual(len(found), 1)
        self.assertIn("d-symbolic", found[0])

    def test_a_name_in_an_unlisted_directory_fails(self):
        found = self.run_check('f("u-symbolic");')
        self.assertIn("u-symbolic", found[0])

    def test_an_empty_file_fails(self):
        (self.icons / "Adwaita/symbolic/a-symbolic.svg").write_text("")
        self.assertIn("a-symbolic", self.run_check('f("a-symbolic");')[0])

    def test_a_broken_symlink_fails(self):
        link = self.icons / "Adwaita/symbolic/a-symbolic.svg"
        link.unlink()
        link.symlink_to(self.icons / "nowhere.svg")
        self.assertIn("a-symbolic", self.run_check('f("a-symbolic");')[0])

    def set_index(self, theme, body):
        (self.icons / theme / "index.theme").write_text(body)

    def test_a_directory_without_size_fails(self):
        self.set_index("Adwaita", INDEX % ("hicolor", "symbolic") + "[symbolic]\n")
        self.assertIn("a-symbolic", self.run_check('f("a-symbolic");')[0])

    def test_a_scale_out_of_range_fails(self):
        self.set_index(
            "Adwaita",
            INDEX % ("hicolor", "symbolic") + "[symbolic]\nSize=16\nScale=17\n",
        )
        self.assertIn("a-symbolic", self.run_check('f("a-symbolic");')[0])

    def test_a_threshold_that_is_not_a_number_fails(self):
        self.set_index(
            "Adwaita",
            INDEX % ("hicolor", "symbolic") + "[symbolic]\nSize=16\nThreshold=x\n",
        )
        self.assertIn("a-symbolic", self.run_check('f("a-symbolic");')[0])

    def test_a_vertical_tab_does_not_split_a_line(self):
        # Sal's str::lines keeps "3\x0bgarbage" as one value, which is not a number.
        self.set_index(
            "Adwaita",
            INDEX % ("hicolor", "symbolic")
            + "[symbolic]\nSize=16\nThreshold=3\x0bgarbage\n",
        )
        self.assertIn("a-symbolic", self.run_check('f("a-symbolic");')[0])

    def test_an_oversized_index_is_not_read(self):
        self.set_index(
            "Adwaita",
            INDEX % ("hicolor", "symbolic")
            + "[symbolic]\nSize=16\n"
            + "#" * icons.MAX_INDEX_FILE,
        )
        self.assertIn(
            "Adwaita has no index.theme", self.run_check('f("a-symbolic");')[0]
        )

    def test_the_first_group_of_a_name_wins(self):
        self.set_index(
            "Adwaita",
            INDEX % ("hicolor", "symbolic")
            + "[symbolic]\nSize=16\n[symbolic]\nSize=16\nScale=1\n[Icon Theme]\nDirectories=u\n",
        )
        self.assertEqual(self.run_check('f("a-symbolic");'), [])
        self.set_index(
            "Adwaita",
            INDEX % ("hicolor", "symbolic")
            + "[symbolic]\nScale=1\n[symbolic]\nSize=16\n",
        )
        self.assertIn("a-symbolic", self.run_check('f("a-symbolic");')[0])

    def test_an_empty_png_hides_a_valid_svg(self):
        (self.icons / "Adwaita/symbolic/a-symbolic.png").write_text("")
        self.assertIn("a-symbolic", self.run_check('f("a-symbolic");')[0])

    def test_directories_past_the_cap_are_ignored(self):
        many = ",".join(f"d{n}" for n in range(icons.MAX_DIRECTORIES)) + ",symbolic"
        self.set_index("Adwaita", INDEX % ("hicolor", many) + "[symbolic]\nSize=16\n")
        self.assertIn("a-symbolic", self.run_check('f("a-symbolic");')[0])

    def test_a_source_dir_without_names_fails(self):
        self.run_check('f("a-symbolic");')
        (self.src / "forge/specs/y/lib.rs").write_text("fn main() {}")
        self.assertIn("forge/specs", icons.problems(self.src, [self.icons])[0])

    def test_a_missing_source_dir_fails(self):
        tree(self.src, {"system/x/main.rs": 'f("a-symbolic");'})
        self.assertIn("forge/specs", icons.problems(self.src, [self.icons])[0])

    def test_missing_adwaita_fails(self):
        (self.icons / "Adwaita" / "index.theme").unlink()
        self.assertIn("no index.theme", self.run_check('f("a-symbolic");')[0])

    def test_missing_inherited_theme_fails(self):
        (self.icons / "AdwaitaLegacy" / "index.theme").unlink()
        self.assertIn("AdwaitaLegacy", self.run_check('f("a-symbolic");')[0])


if __name__ == "__main__":
    unittest.main()
