"""cosmic-comp's build keeps the option that loads its key bindings beside a command (#144)
(python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests -v).

A command on cosmic-comp's command line makes it a kiosk, which loads no key bindings.
--keep-shortcuts, an option of Athanor's cosmic-comp patch, keeps them. No session of the image
starts cosmic-comp; the patch leaves with its package (#1602). The greeter no longer runs on it
either: athanor-sulphur's greeter mode binds only the switches
to a text console (doc_own_stack.md OS21;
forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/src/fixture/greeter.rs#greeter_keys_only_the_terminal_switch_is_bound).
"""

import unittest
from pathlib import Path

SPECS = Path(__file__).resolve().parents[2]
COMP = SPECS / "cosmic-comp"


class CompositorShortcuts(unittest.TestCase):
    def test_the_cosmic_comp_build_applies_the_patch_that_adds_the_option(self):
        spec = (COMP / "cosmic-comp.spec").read_text()
        patches = [
            line.split()[1] for line in spec.splitlines() if line.startswith("Patch")
        ]
        adding = [
            name
            for name in patches
            if '+            Some("--keep-shortcuts") => {'
            in (COMP / "SOURCES" / name).read_text()
        ]
        self.assertEqual(len(adding), 1, patches)


if __name__ == "__main__":
    unittest.main()
