"""The desktop session keeps cosmic-comp's key bindings (#144)
(python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests -v).

A command on cosmic-comp's command line makes it a kiosk, which loads no key bindings.
athanor-session passes --keep-shortcuts, an option of Athanor's cosmic-comp patch. The
greeter no longer runs on cosmic-comp: athanor-sulphur's greeter mode binds only the switches
to a text console (doc_own_stack.md OS21;
forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/src/fixture/greeter.rs#greeter_keys_only_the_terminal_switch_is_bound).
"""

import shlex
import unittest
from pathlib import Path

SPECS = Path(__file__).resolve().parents[2]
BIN = SPECS / "athanor-system-config/SOURCES/usr/bin"
COMP = SPECS / "cosmic-comp"


def compositor_args(script):
    """The arguments of the cosmic-comp the script execs, up to its client command."""
    lines = [
        line
        for line in (BIN / script).read_text().splitlines()
        if line.startswith("exec ")
    ]
    words = shlex.split(lines[-1])
    return words[words.index("cosmic-comp") + 1 :]


class CompositorShortcuts(unittest.TestCase):
    def test_the_session_keeps_its_key_bindings(self):
        args = compositor_args("athanor-session")
        self.assertEqual(args, ["--keep-shortcuts", "/usr/bin/athanor-desktop"])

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
