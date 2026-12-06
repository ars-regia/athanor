"""Bazaar's configuration on the image (doc_software.md section 10.1, acceptance item 17)
(python3 -B -m unittest discover -s forge/specs/athanor-bazaar/tests -v).

The main configuration is compiled into Bazaar, so these files are the whole policy: no hook
(a hook runs a shell snippet on a user action), one updater, and no process at login.
"""

import re
import unittest
from pathlib import Path

import yaml

PKG = Path(__file__).resolve().parents[1]
CONFIG = PKG / "SOURCES/usr/share/athanor/bazaar"
SHIPPED = "/usr/share/athanor/bazaar/"


# The top-level keys Bazaar 0.10.1 reads from the main configuration (Bz.MainConfig in
# src/config-types.vala). The upstream source is not in the checkout, so a bump of Version in
# the spec must update this list from that file; Bazaar drops a configuration it cannot
# parse with only a g_warning, so an unknown key must fail here and not in the field.
MAIN_KEYS = {
    "txt-blocklist-paths",
    "blocklist-version",
    "yaml-blocklist-paths",
    "curated-config-version",
    "curated-config-paths",
    "override-eol-markings",
    "hooks",
    "search-biases",
    "start-on-curated",
    "hide-auto-update-options",
}


def load(path):
    """A shipped YAML file, parsed; Bazaar's own parser is not run here."""
    return yaml.safe_load(path.read_text())


def keys(path):
    """Top-level mapping keys of a YAML file."""
    return list(load(path))


class BazaarConfig(unittest.TestCase):
    def test_every_shipped_yaml_file_parses_to_a_mapping(self):
        files = sorted(CONFIG.glob("*.yaml"))
        self.assertEqual(
            [f.name for f in files], ["blocklist.yaml", "config.yaml", "curated.yaml"]
        )
        for f in files:
            self.assertIsInstance(load(f), dict, f.name)

    def test_main_configuration_has_the_keys_athanor_relies_on(self):
        config = load(CONFIG / "config.yaml")
        for key in ("curated-config-paths", "yaml-blocklist-paths"):
            self.assertIsInstance(config[key], list, key)
            self.assertTrue(all(isinstance(p, str) for p in config[key]), key)
        self.assertIs(config["hide-auto-update-options"], True)

    def test_main_configuration_names_only_keys_this_bazaar_reads(self):
        self.assertEqual(set(keys(CONFIG / "config.yaml")) - MAIN_KEYS, set())

    def test_blocklist_and_curated_page_have_their_top_level_shape(self):
        blocklists = load(CONFIG / "blocklist.yaml")["blocklists"]
        self.assertTrue(blocklists)
        for entry in blocklists:
            self.assertIsInstance(entry["priority"], int)
            self.assertTrue(entry["block"])
            self.assertTrue(all(isinstance(a, str) for a in entry["block"]))
        rows = load(CONFIG / "curated.yaml")["rows"]
        self.assertIsInstance(rows, list)
        self.assertTrue(rows)

    def test_main_configuration_names_no_hook(self):
        self.assertNotIn("hooks", keys(CONFIG / "config.yaml"))

    def test_the_only_updater_is_the_system_timer(self):
        self.assertIs(load(CONFIG / "config.yaml")["hide-auto-update-options"], True)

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
