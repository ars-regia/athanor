#!/usr/bin/python3
"""compare.py <golden-dir> <actual-dir> <tag>...

A case passes when at most TOLERANCE pixels differ from its golden image by more than
a 2 % colour distance. The count is read from the difference mask `magick compare`
writes, not from its AE metric: ImageMagick 7.1.2 prints AE multiplied by the quantum
range (65535 per pixel in Q16), older releases print the plain count. Spike P3 measured 0 between runs on one
machine; llvmpipe chooses its code path from the host CPU, so 64 pixels, 0.003 % of a
1920x1080 frame, is allowed between runner generations. The smallest thing that can move
on a surface, a 12 px badge, is 113 pixels.

The dock's captures, the goldens under golden/dock, allow 16: its running indicator is
2 px across a 32 px button at scale 1.0, 64 pixels. Every other surface keeps 64.

Settings' pages share the sidebar, which each new page changes by a row (doc_settings.md SE3). A
golden directory named settings-<page> is compared without it: the window must stand where its
golden's does at the same size, found by trimming the backdrop, and the sidebar below the title
bar, at the left or in right to left at the right, is painted black in both images before the
count. settings-landing is the sidebar's own golden and is compared whole.
"""
import re
import subprocess
import sys
from pathlib import Path

TOLERANCE = 64
DOCK_TOLERANCE = 16
# Sal's title bar with its separator, in pixels at scale 1.0: the masked sidebar starts below it.
TITLE_BAR = 36
# The window's frame, in pixels at scale 1.0 (4 drawn, 7 at 1.5): kept out of the mask, so it is compared.
FRAME = 6
# The window's edge to past the sidebar's list, in pixels at scale 1.0: the page starts at 279.
SIDEBAR = 265


def tolerance(golden_dir, tag):
    if golden_dir.name == "dock":
        return DOCK_TOLERANCE
    return TOLERANCE


def parse_count(text):
    match = re.match(r"\s*([0-9]+(?:\.[0-9]+)?(?:e[+-]?[0-9]+)?)", text)
    if not match:
        raise ValueError(f"not a pixel count: {text!r}")
    return int(float(match.group(1)))


def verdict(differing, allowed=TOLERANCE):
    return differing <= allowed


def differing_pixels(golden, actual, diff):
    # The mask is white where the images differ and black elsewhere. compare exits 1 when
    # the images differ: that is an answer, not a failure.
    result = subprocess.run(["magick", "compare", "-fuzz", "2%", "-highlight-color", "white",
                             "-lowlight-color", "black", "-compose", "src", str(golden), str(actual), str(diff)],
                            capture_output=True, text=True, check=False)
    if result.returncode not in (0, 1):
        raise RuntimeError(result.stderr.strip())
    count = subprocess.run(["magick", str(diff), "-format", "%[fx:round(mean*w*h)]", "info:"],
                           capture_output=True, text=True, check=True)
    return parse_count(count.stdout)


def sidebar_masked(golden_dir):
    return golden_dir.name.startswith("settings-") and golden_dir.name != "settings-landing"


def window_box(image):
    """(width, height, x, y) of what is not the backdrop: the window with its frame, and not its shadow. The rig's
    compositor stays in the light mode in every scene. Past the focus outline its shadow moves a channel of the
    backdrop, #27292A, by 2 levels of 255 (measured in 144 captures of Settings, light and dark), and with no outline
    by 4 next to the window (computed from the tokens); the trim leaves out both. A dark mode's shadow would move it
    by up to 26, and widen the box."""
    result = subprocess.run(["magick", str(image), "-fuzz", "2%", "-format", "%@", "info:"],
                            capture_output=True, text=True, check=True)
    match = re.fullmatch(r"([0-9]+)x([0-9]+)\+([0-9]+)\+([0-9]+)", result.stdout.strip())
    if not match:
        raise ValueError(f"not a box: {result.stdout!r}")
    return tuple(int(value) for value in match.groups())


def sidebar_rectangle(box, tag):
    """The sidebar of the window `box`, below its title bar and inside its frame, as left, top,
    right and bottom, inclusive; right to left it is at the right. The tag ends in
    -<scale>-<language>."""
    width, height, x, y = box
    scale = float(tag.split("-")[-2])
    frame = round(FRAME * scale)
    # The split of `frame` in athanor-settings' window.rs gives the sidebar its own width
    # (test_compare.py holds the code).
    side = round(SIDEBAR * scale)
    if tag.endswith("-rtl"):
        left, right = x + width - side, x + width - 1 - frame
    else:
        left, right = x + frame, x + side - 1
    return left, y + round(TITLE_BAR * scale), right, y + height - 1 - frame


def mask(image, rectangle, out):
    subprocess.run(["magick", str(image), "-fill", "black", "-draw", "rectangle %d,%d %d,%d" % rectangle,
                    str(out)], capture_output=True, text=True, check=True)
    return out


def main(argv):
    if len(argv) < 3:
        print(__doc__, file=sys.stderr)
        return 2
    golden_dir, actual_dir, tags = Path(argv[0]), Path(argv[1]), argv[2:]
    failed = 0
    for tag in tags:
        golden, actual = golden_dir / f"{tag}.png", actual_dir / f"{tag}.png"
        if not golden.exists():
            print(f"FAIL {tag}: no golden image; run rig.sh update-goldens and review it")
            failed += 1
            continue
        if sidebar_masked(golden_dir):
            box, moved = window_box(golden), window_box(actual)
            if moved != box:
                print(f"FAIL {tag}: the window is {moved} (width, height, x, y), its golden's {box}")
                failed += 1
                continue
            rectangle = sidebar_rectangle(box, tag)
            golden = mask(golden, rectangle, actual_dir / f"{tag}-golden-masked.png")
            actual = mask(actual, rectangle, actual_dir / f"{tag}-masked.png")
        differing = differing_pixels(golden, actual, actual_dir / f"{tag}-diff.png")
        allowed = tolerance(golden_dir, tag)
        ok = verdict(differing, allowed)
        failed += not ok
        print(f"{'ok  ' if ok else 'FAIL'} {tag}: {differing} pixel(s) differ (tolerance {allowed})")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
