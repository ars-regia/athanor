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
                "Adwaita/index.theme": "[Icon Theme]\nInherits=AdwaitaLegacy,hicolor\n",
                "Adwaita/symbolic/a-symbolic.svg": "",
                "AdwaitaLegacy/index.theme": "[Icon Theme]\nInherits=hicolor\n",
                "AdwaitaLegacy/legacy/b-symbolic.symbolic.png": "",
                "hicolor/index.theme": "[Icon Theme]\n",
                "hicolor/scalable/c-symbolic.svg": "",
                "Cosmic/index.theme": "[Icon Theme]\n",
                "Cosmic/scalable/d-symbolic.svg": "",
            },
        )

    def run_check(self, source):
        tree(self.src, {"system/x/main.rs": source})
        return icons.problems(self.src, [self.icons])

    def test_names_resolve_in_adwaita_legacy_and_hicolor(self):
        self.assertEqual(
            self.run_check('f("a-symbolic"); f("b-symbolic"); f("c-symbolic");'), []
        )

    def test_a_name_only_in_cosmic_is_reported(self):
        found = self.run_check('f("a-symbolic"); f("d-symbolic");')
        self.assertEqual(len(found), 1)
        self.assertIn("d-symbolic", found[0])

    def test_no_names_fails(self):
        self.assertIn("no -symbolic name", self.run_check("fn main() {}")[0])

    def test_missing_adwaita_fails(self):
        (self.icons / "Adwaita" / "index.theme").unlink()
        self.assertIn("no index.theme", self.run_check('f("a-symbolic");')[0])

    def test_missing_inherited_theme_fails(self):
        (self.icons / "AdwaitaLegacy" / "index.theme").unlink()
        self.assertIn("AdwaitaLegacy", self.run_check('f("a-symbolic");')[0])


if __name__ == "__main__":
    unittest.main()
