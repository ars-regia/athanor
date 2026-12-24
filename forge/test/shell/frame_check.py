#!/usr/bin/python3
"""frame_check.py <frames directory> <width> <height> <png>: no frame draws outside the settled one.

A still compared with a golden misses what one frame shows and the next removes, as the control
center drawn for one frame at the output's corner (#2174). athanor-sulphur-tap, athanor-sulphur
with its rig-only feature `frame-tap`, writes every frame it draws as <output>-<tick>.rgba. The
first is the output before the surface opens, the last the output once it has settled; the box where
the two differ is where the surface belongs, and every pixel a frame between them changes must lie
in it. The first frame that breaks this goes to <png>. Fails too when the run proves nothing: fewer
than three frames, frames of a second output, which nothing here reads, or a settled box too small to
be a surface or wider than half the output, where a stray frame would hide: something else changed
between the first frame and the last, or one of the two is itself stray.

shortcut: a surface that slides in from outside its place breaks the rule by design; give it a box
of its own when such a surface is added.
"""

import struct
import sys
import zlib
from pathlib import Path

# The smallest side of a surface, in pixels: a cursor or a clock's digits are smaller.
SMALLEST = 100


def changed(before, after, width, height):
    """(left, top, right, bottom), inclusive, of the pixels that differ, or None."""
    row = width * 4
    left, right, top, bottom = width, -1, None, None
    for y in range(height):
        a, b = before[y * row : (y + 1) * row], after[y * row : (y + 1) * row]
        if a == b:
            continue
        top, bottom = y if top is None else top, y
        columns = [x for x in range(width) if a[x * 4 : x * 4 + 4] != b[x * 4 : x * 4 + 4]]
        left, right = min(left, columns[0]), max(right, columns[-1])
    return None if top is None else (left, top, right, bottom)


def inside(box, outer):
    return box[0] >= outer[0] and box[1] >= outer[1] and box[2] <= outer[2] and box[3] <= outer[3]


def check(files, width, height):
    """(what is wrong or None, the frame that shows it or None, the settled box or None)."""
    if len(files) < 3:
        return f"{len(files)} frame(s) recorded, at least 3 expected", None, None
    for file in files:
        if file.stat().st_size != width * height * 4:
            return f"{file.name} is not a {width}x{height} frame", None, None
    first, last = files[0].read_bytes(), files[-1].read_bytes()
    settled = changed(first, last, width, height)
    if settled is None:
        return "the settled frame equals the first: no surface appeared", None, None
    if min(settled[2] - settled[0], settled[3] - settled[1]) + 1 < SMALLEST:
        return f"the settled frame changes only {settled}: no surface appeared", None, settled
    if settled[2] - settled[0] + 1 > width // 2:
        return f"the settled frame changes {settled}, wider than half the output", files[-1], settled
    for file in files[1:-1]:
        box = changed(first, file.read_bytes(), width, height)
        if box and not inside(box, settled):
            return f"{file.name} draws at {box}, outside {settled}", file, settled
    return None, None, settled


def png(pixels, width, height):
    """An 8-bit RGBA PNG of `pixels`."""

    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))

    row = width * 4
    lines = b"".join(b"\0" + pixels[y * row : (y + 1) * row] for y in range(height))
    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(lines)) + chunk(b"IEND", b"")


def main(argv):
    if len(argv) != 4:
        print(__doc__, file=sys.stderr)
        return 2
    width, height = int(argv[1]), int(argv[2])
    files = sorted(Path(argv[0]).glob("*.rgba"))
    if others := [file.name for file in files if not file.name.startswith("0-")]:
        print(f"FAIL {others[0]} is a frame of a second output", file=sys.stderr)
        return 1
    wrong, frame, settled = check(files, width, height)
    if frame:
        Path(argv[3]).write_bytes(png(frame.read_bytes(), width, height))
    if wrong:
        print(f"FAIL {wrong}", file=sys.stderr)
        return 1
    print(f"{len(files)} frames, each inside {settled}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
