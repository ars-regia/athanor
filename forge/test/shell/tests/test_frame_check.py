"""frame_check.py on made frames, and the feature that records them kept out of the packages
(python3 -B -m unittest discover -s forge/test/shell/tests -v)."""

import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

SHELL = Path(__file__).resolve().parent.parent
REPO = SHELL.parents[2]
sys.path.insert(0, str(SHELL))

import frame_check  # noqa: E402
import ring_check  # noqa: E402

WIDTH, HEIGHT = 320, 200


def frame(*boxes):
    """A black frame with each (left, top, right, bottom), inclusive, painted white."""
    pixels = bytearray(b"\0\0\0\xff" * (WIDTH * HEIGHT))
    for left, top, right, bottom in boxes:
        for y in range(top, bottom + 1):
            start = (y * WIDTH + left) * 4
            pixels[start : start + (right - left + 1) * 4] = b"\xff" * ((right - left + 1) * 4)
    return bytes(pixels)


PANEL = (180, 10, 309, 150)


class FrameCheckTests(unittest.TestCase):
    def run_on(self, *frames):
        """(exit code, stderr, the PNG written or None) of the check on `frames`."""
        with tempfile.TemporaryDirectory() as scratch:
            for tick, pixels in enumerate(frames):
                (Path(scratch) / f"0-{tick:08}.rgba").write_bytes(pixels)
            shown, errors = Path(scratch) / "frame.png", io.StringIO()
            with contextlib.redirect_stderr(errors), contextlib.redirect_stdout(io.StringIO()):
                code = frame_check.main([scratch, str(WIDTH), str(HEIGHT), str(shown)])
            return code, errors.getvalue(), shown.read_bytes() if shown.exists() else None

    def test_a_surface_drawn_in_its_place_passes_and_the_settled_frame_is_kept(self):
        growing = frame((200, 20, 300, 100))
        code, errors, shown = self.run_on(frame(), growing, frame(PANEL))
        self.assertEqual((code, errors), (0, ""))
        self.assertEqual(shown, frame_check.png(frame(PANEL), WIDTH, HEIGHT))

    def test_one_frame_at_the_corner_fails_and_is_kept(self):
        corner = frame((8, 8, 137, 148))
        code, errors, shown = self.run_on(frame(), frame(), corner, frame(PANEL), frame(PANEL))
        self.assertEqual(code, 1)
        self.assertIn("0-00000002.rgba draws at (8, 8, 143, 151)", errors)
        width, height, rows = ring_check.read_png(shown)
        self.assertEqual((width, height), (WIDTH, HEIGHT))
        self.assertEqual(rows[8][7:9], [(0, 0, 0), (255, 255, 255)])

    def test_a_tile_outside_on_each_side_fails(self):
        for pixel in ((175, 20), (312, 20), (200, 7), (200, 152)):
            with self.subTest(pixel):
                stray = frame(PANEL, (*pixel, *pixel))
                self.assertEqual(self.run_on(frame(), stray, frame(PANEL))[0], 1)

    def test_a_stray_frame_between_two_surfaces_fails(self):
        """The bar spans the output, so the box around it and its popover holds the stray frame."""
        bar, popover = (0, 0, 319, 23), (180, 32, 309, 150)
        code, errors, _ = self.run_on(frame(), frame(bar), frame(bar, (8, 32, 137, 150)), frame(bar, popover))
        self.assertEqual(code, 1)
        self.assertIn("0-00000002.rgba draws at", errors)
        self.assertEqual(self.run_on(frame(), frame(bar), frame(bar, popover))[0], 0)

    def test_a_settled_frame_that_leaves_little_free_fails(self):
        settled = frame((0, 0, 319, 159))
        code, errors, shown = self.run_on(frame(), frame(PANEL), settled)
        self.assertEqual(code, 1)
        self.assertIn("less than a quarter", errors)
        self.assertEqual(shown, frame_check.png(settled, WIDTH, HEIGHT))

    def test_a_first_frame_that_shows_something_fails(self):
        code, errors, shown = self.run_on(frame((8, 8, 137, 148)), frame(), frame(PANEL))
        self.assertEqual(code, 1)
        self.assertIn("the first frame, is not empty", errors)
        self.assertIsNotNone(shown)

    def test_a_frame_of_a_second_output_fails(self):
        with tempfile.TemporaryDirectory() as scratch:
            for name, pixels in (("0-1", frame()), ("0-2", frame()), ("0-3", frame(PANEL)), ("1-2", frame())):
                (Path(scratch) / f"{name}.rgba").write_bytes(pixels)
            errors = io.StringIO()
            with contextlib.redirect_stderr(errors):
                self.assertEqual(frame_check.main([scratch, str(WIDTH), str(HEIGHT), f"{scratch}/f.png"]), 1)
            self.assertIn("1-2.rgba is a frame of a second output", errors.getvalue())

    def test_a_run_that_saw_nothing_fails(self):
        for name, frames, said in (
            ("no frame", (), "0 frame(s)"),
            ("two frames", (frame(), frame(PANEL)), "2 frame(s)"),
            ("no surface", (frame(), frame(PANEL), frame()), "no surface appeared"),
            ("a cursor", (frame(), frame(), frame((5, 5, 20, 20))), "no surface appeared"),
            ("a cut frame", (frame(), frame()[:-4], frame(PANEL)), "is not a 320x200 frame"),
        ):
            with self.subTest(name):
                code, errors, _ = self.run_on(*frames)
                self.assertEqual(code, 1)
                self.assertIn(said, errors)


class TapFeatureTests(unittest.TestCase):
    def test_no_package_and_no_other_crate_turns_the_tap_on(self):
        """The compositor that records frames never reaches the image: no spec builds it, no
        manifest depends on it, and it is not a default feature."""
        own = REPO / "forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/Cargo.toml"
        lines = [line for line in own.read_text().splitlines() if not line.startswith("#")]
        self.assertEqual([line for line in lines if "frame-tap" in line], ["frame-tap = []"])
        self.assertFalse([line for line in lines if line.startswith("default ")])
        files = [*REPO.glob("forge/specs/**/*.spec"), *REPO.glob("forge/specs/**/Cargo.toml")]
        files += [*REPO.glob("system/**/Cargo.toml"), REPO / "Cargo.toml"]
        self.assertGreater(len(files), 50)
        self.assertEqual([f for f in files if f != own and "frame-tap" in f.read_text()], [])
        spec = (REPO / "forge/specs/athanor-sulphur/athanor-sulphur.spec").read_text()
        self.assertNotIn("features", spec)


if __name__ == "__main__":
    unittest.main()
