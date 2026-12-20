"""The installed LINGUAS list is the union of every crate's po/LINGUAS (doc_languages.md LN16)
(python3 -B -m unittest discover -s forge/specs/athanor-system-config/tests)."""

import unittest
from pathlib import Path

SPECS = Path(__file__).resolve().parents[2]
INSTALLED = SPECS / "athanor-system-config" / "SOURCES" / "usr" / "share" / "athanor" / "i18n" / "LINGUAS"


def codes(path):
    lines = (line.split("#")[0].strip() for line in path.read_text().splitlines())
    return {line for line in lines if line}


class Linguas(unittest.TestCase):
    def test_installed_list_is_the_union_of_the_crates(self):
        union = set()
        for path in SPECS.glob("*/*/po/LINGUAS"):
            union |= codes(path)
        self.assertTrue(union)
        self.assertEqual(codes(INSTALLED), union)


if __name__ == "__main__":
    unittest.main()
