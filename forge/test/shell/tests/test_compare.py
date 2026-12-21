import contextlib
import io
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import compare


class CompareTest(unittest.TestCase):
    def test_fx_prints_the_count_plain_or_in_exponent_form(self):
        self.assertEqual(compare.parse_count("0"), 0)
        self.assertEqual(compare.parse_count("188\n"), 188)
        self.assertEqual(compare.parse_count("2.0736e+06"), 2073600)

    def test_garbage_is_an_error_not_a_pass(self):
        with self.assertRaises(ValueError):
            compare.parse_count("magick: unable to open image")

    def test_the_tolerance_is_sixty_four_pixels(self):
        self.assertEqual(compare.TOLERANCE, 64)
        self.assertTrue(compare.verdict(64))
        self.assertFalse(compare.verdict(65))

    def test_a_dock_case_fails_without_its_running_indicator(self):
        # The indicator is 2 px across a 32 px button at scale 1.0: 64 pixels, which the
        # default tolerance would let through.
        missing_indicator = 2 * 32
        dock = Path("/repo/forge/test/shell/golden/dock")
        allowed = compare.tolerance(dock, "dock-light-1.0-en")
        self.assertEqual(allowed, 16)
        self.assertFalse(compare.verdict(missing_indicator, allowed))
        self.assertTrue(compare.verdict(0, allowed))

    def test_other_surfaces_keep_the_default_tolerance(self):
        self.assertEqual(compare.tolerance(Path("golden/bar"), "bar-light"), compare.TOLERANCE)
        self.assertEqual(compare.tolerance(Path("golden/layout"), "layout-float-top-visible-2o-1.0-land"),
                         compare.TOLERANCE)

    def test_the_sidebar_is_the_start_half_below_the_title_bar(self):
        box = (1257, 566, 332, 132)
        self.assertEqual(compare.sidebar_rectangle(box, "settings-mouse-light-1.0-en"), (338, 168, 959, 691))
        self.assertEqual(compare.sidebar_rectangle(box, "settings-mouse-light-1.0-rtl"), (961, 168, 1582, 691))
        self.assertEqual(compare.sidebar_rectangle((1886, 849, 18, 116), "settings-mouse-dark-1.5-de"),
                         (27, 170, 960, 955))

    def test_the_mask_takes_the_split_settings_draws(self):
        # compare.py masks half the window because Settings' `frame` puts the sidebar and the page
        # in one row, a column each, with nothing that sizes either. Any change to its code fails
        # here, to be read against the mask (SL3's split view gives the sidebar its own width).
        window = (Path(__file__).resolve().parents[4] / "forge/specs/athanor-settings"
                  / "athanor-settings-1.0.0/src/window.rs").read_text(encoding="utf-8")
        frame = window[window.index("\nfn frame("):]
        frame = frame[: frame.index("\n}\n")]
        code = [line.strip() for line in frame.splitlines()[2:] if line.strip() and not line.strip().startswith("//")]
        self.assertEqual(code, [
            'let mut ui = Ui::new(&tr("Settings"), look.theme.clone(), rtl);',
            "ui.min_width = WIDTH;",
            "ui.min_height = 560.0;",
            "let body = ui.add(Ui::ROOT, Kind::Row);",
            "let side = ui.add(body, Kind::Column);",
            'let search = ui.field(side, &tr("Search settings"), "");',
            'let nav = ui.list(side, &tr("Pages"));',
            "let page = ui.add(body, Kind::Column);",
            "(ui, search, nav, page)",
        ])

    def test_only_settings_pages_but_the_landing_page_are_masked(self):
        self.assertTrue(compare.sidebar_masked(Path("golden/settings-mouse")))
        self.assertTrue(compare.sidebar_masked(Path("golden/settings-keyboard-refused")))
        self.assertFalse(compare.sidebar_masked(Path("golden/settings-landing")))
        self.assertFalse(compare.sidebar_masked(Path("golden/control-center")))


# A 1.0 scene of 400x300: a 300x200 window at +50+40 on the backdrop, its title bar 36 px tall.
BACKDROP, WINDOW = "#27292A", "rectangle 50,40 349,239"
# 200 pixels in each half of the window below its title bar, and the window moved by 10 px.
LEFT, RIGHT, MOVED = "rectangle 70,120 89,129", "rectangle 250,120 269,129", "rectangle 60,40 359,239"


# Required in the rig, where `rig.sh surface` runs them before every comparison: there a missing
# magick fails instead of skipping.
@unittest.skipUnless(shutil.which("magick") or os.environ.get("ATHANOR_REQUIRE_MAGICK") == "1",
                     "compare.py runs ImageMagick 7's magick")
class SidebarMaskTest(unittest.TestCase):
    def scene(self, path, *draws):
        args = ["magick", "-size", "400x300", f"xc:{BACKDROP}", "-fill", "white", "-draw", draws[0]]
        for draw in draws[1:]:
            args += ["-fill", "red", "-draw", draw]
        subprocess.run([*args, str(path)], check=True)

    def compare(self, surface, tag, *actual, golden=(WINDOW,)):
        with tempfile.TemporaryDirectory() as tmp:
            golden_dir, actual_dir = Path(tmp) / surface, Path(tmp) / "out"
            golden_dir.mkdir()
            actual_dir.mkdir()
            self.scene(golden_dir / f"{tag}.png", *golden)
            self.scene(actual_dir / f"{tag}.png", *actual)
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = compare.main([str(golden_dir), str(actual_dir), tag])
            return code, out.getvalue()

    def test_a_change_of_the_sidebar_alone_passes(self):
        code, out = self.compare("settings-mouse", "settings-mouse-light-1.0-en", WINDOW, LEFT)
        self.assertEqual(code, 0, out)
        self.assertIn("0 pixel(s) differ", out)

    def test_a_change_of_the_page_fails(self):
        code, out = self.compare("settings-mouse", "settings-mouse-light-1.0-en", WINDOW, RIGHT)
        self.assertEqual(code, 1, out)
        self.assertIn("200 pixel(s) differ", out)

    def test_a_moved_window_fails(self):
        code, out = self.compare("settings-mouse", "settings-mouse-light-1.0-en", MOVED)
        self.assertEqual(code, 1, out)
        self.assertIn("FAIL settings-mouse-light-1.0-en: the window is (300, 200, 60, 40)", out)

    def test_right_to_left_masks_the_right_half(self):
        code, out = self.compare("settings-mouse", "settings-mouse-light-1.0-rtl", WINDOW, RIGHT)
        self.assertEqual(code, 0, out)
        code, out = self.compare("settings-mouse", "settings-mouse-light-1.0-rtl", WINDOW, LEFT)
        self.assertEqual(code, 1, out)

    def test_the_landing_page_is_compared_whole(self):
        code, out = self.compare("settings-landing", "settings-landing-light-1.0-en", WINDOW, LEFT)
        self.assertEqual(code, 1, out)


if __name__ == "__main__":
    unittest.main()
