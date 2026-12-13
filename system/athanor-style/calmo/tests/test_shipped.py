"""The contrast check measures the palettes the toolkit ships (#1911)."""

import re
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import contrast
import generate
import tokens as tk

SAL_RS = Path(__file__).resolve().parent.parent / "generated" / "sal.rs"
BLOCK = re.compile(r"pub const (\w+): Palette = Palette \{\n(.*?)\n\};", re.S)
FIELD = re.compile(r"(\w+): \[(\d+), (\d+), (\d+), (\d+)\],")


def rgba8(colour):
    return [round(c * 255) for c in colour]


def shipped(text):
    """{variant: {token: [r, g, b, a]}} of the `Palette` constants of a generated sal.rs."""
    return {
        name: {f[0]: [int(n) for n in f[1:]] for f in FIELD.findall(body)}
        for name, body in BLOCK.findall(text)
    }


def disagreements(text, tokens):
    """[(variant, token, shipped, measured)] where the check's named rows differ from `text`."""
    file = shipped(text)
    found = []
    for label, variant, palette in contrast.palettes(tk.sal(tokens))[: len(tk.VARIANTS)]:
        theirs = file[variant.upper().replace("-", "_")]
        for name, colour in palette.items():
            ours = rgba8(colour)
            if theirs[name] != ours:
                found.append((variant, name, theirs[name], ours))
    return found


class ShippedTest(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        self.tokens = tk.load()
        self.text = SAL_RS.read_text(encoding="utf-8")

    def test_the_named_rows_are_the_palettes_sal_rs_ships(self):
        self.assertEqual(disagreements(self.text, self.tokens), [])

    def test_the_generator_and_the_file_agree(self):
        self.assertEqual(generate.sal_rs(self.tokens), self.text)

    def test_a_hand_edited_file_is_reported(self):
        edited = self.text.replace("acc: [145, 65, 172, 255]", "acc: [145, 65, 173, 255]", 1)
        self.assertEqual([d[:2] for d in disagreements(edited, self.tokens)], [("light", "acc")])

    def test_the_dark_accent_ink_is_white_on_the_factory_purple(self):
        rows = {
            (case, fg): ratio
            for case, fg, bg, _, ratio, _ in contrast.check(tk.sal(self.tokens))
            if bg == "acc"
        }
        self.assertAlmostEqual(rows[("dark", "acc_ink")], 5.91, places=2)

    def test_high_contrast_ships_its_own_accent(self):
        palette = tk.shipped_colours(tk.sal(self.tokens), "dark-hc")
        self.assertEqual(rgba8(palette["acc"]), shipped(self.text)["DARK_HC"]["acc"])
        self.assertNotEqual(shipped(self.text)["DARK_HC"]["acc"], [145, 65, 172, 255])


if __name__ == "__main__":
    unittest.main()
