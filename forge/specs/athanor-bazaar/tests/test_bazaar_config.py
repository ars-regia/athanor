"""Bazaar's configuration on the image (doc_software.md section 10.1, acceptance item 17)
(python3 -B -m unittest discover -s forge/specs/athanor-bazaar/tests -v).

The main configuration is compiled into Bazaar, so these files are the whole policy: no hook
(a hook runs a shell snippet on a user action), one updater, and no process at login.
"""

import re
import unittest
from pathlib import Path

PKG = Path(__file__).resolve().parents[1]
CONFIG = PKG / "SOURCES/usr/share/athanor/bazaar"
SHIPPED = "/usr/share/athanor/bazaar/"


def keys(path):
    """Top-level mapping keys of a YAML file."""
    return re.findall(r"^([A-Za-z][\w-]*):", path.read_text(), re.M)


class BazaarConfig(unittest.TestCase):
    def test_main_configuration_names_no_hook(self):
        self.assertNotIn("hooks", keys(CONFIG / "config.yaml"))

    def test_the_only_updater_is_the_system_timer(self):
        self.assertRegex(
            (CONFIG / "config.yaml").read_text(), r"(?m)^hide-auto-update-options: true$"
        )

    def test_listed_files_exist_and_lie_in_the_package(self):
        text = (CONFIG / "config.yaml").read_text()
        paths = re.findall(r"^\s+- (/\S+)$", text, re.M)
        self.assertTrue(paths)
        for path in paths:
            self.assertTrue(path.startswith(SHIPPED), path)
            self.assertTrue((CONFIG / path[len(SHIPPED) :]).is_file(), path)

    def test_the_spec_compiles_in_the_configuration_and_the_tree_has_no_autostart(self):
        spec = (PKG / "athanor-bazaar.spec").read_text()
        self.assertIn(
            "-D hardcoded_main_config_path=%{athanor_dir}/config.yaml", spec
        )
        self.assertIn("%global athanor_dir %{_datadir}/athanor/bazaar", spec)
        self.assertEqual(
            [p for p in PKG.rglob("*") if "autostart" in str(p.relative_to(PKG))], []
        )


if __name__ == "__main__":
    unittest.main()
