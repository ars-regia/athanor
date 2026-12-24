#!/usr/bin/python3
"""frame_check.py <frames directory> <width> <height> <png>: no frame draws outside the settled one.

A still compared with a golden misses what one frame shows and the next removes, as the control
center drawn for one frame at the output's corner (#2174). athanor-sulphur-tap, athanor-sulphur
with its rig-only feature `frame-tap`, writes every frame it draws as <output>-<tick>.rgba. The
first is the empty output, of one colour, the last the output once it has settled. The tiles of
TILE pixels where the two differ are where the surfaces belong, and every tile a frame between them
changes must be one of these. The first frame that breaks this goes to <png>, or else the settled
one, when it shows anything. Fails too when the run proves nothing: fewer than three frames, frames
of a second output, which nothing here reads, a first frame that shows something, a settled change
too small to be a surface, or one that leaves less than a quarter of the output free, as behind a
dialog that dims it, where hardly a frame can stray. That the settled frame holds the surface and nothing stray is for `rig.sh frames` to say,
which compares it with the picture that `rig.sh surface` held to the goldens.

shortcut: a stray frame over another surface, as a popover's over the bar, is seen only where it
leaves that surface; record the surface alone when one must be seen there.
"""

import struct
import sys
import zlib
from pathlib import Path

# The smallest side of a surface, in pixels: a cursor or a clock's digits are smaller.
SMALLEST = 100


# The side of a tile: a frame may stray by less than this past the surface's edge.
TILE = 8


def changed(before, after, width, height):
    """The tiles, as (column, row), with a pixel that differs."""
    row, step = width * 4, TILE * 4
    tiles = set()
    for y in range(height):
        a, b = before[y * row : (y + 1) * row], after[y * row : (y + 1) * row]
        if a != b:
            tiles.update((x // step, y // TILE) for x in range(0, row, step) if a[x : x + step] != b[x : x + step])
    return tiles


def bounds(tiles):
    """(left, top, right, bottom), inclusive, in pixels, of the box around `tiles`."""
    columns, rows = [x for x, _ in tiles], [y for _, y in tiles]
    low, high = (min(columns), min(rows)), (max(columns), max(rows))
    return low[0] * TILE, low[1] * TILE, high[0] * TILE + TILE - 1, high[1] * TILE + TILE - 1


def check(files, width, height):
    """(what is wrong or None, the frame that shows it or None, the settled box or None)."""
    if len(files) < 3:
        return f"{len(files)} frame(s) recorded, at least 3 expected", None, None
    for file in files:
        if file.stat().st_size != width * height * 4:
            return f"{file.name} is not a {width}x{height} frame", None, None
    first, last = files[0].read_bytes(), files[-1].read_bytes()
    if first != first[:4] * (width * height):
        return f"{files[0].name}, the first frame, is not empty", files[0], None
    settled = changed(first, last, width, height)
    if not settled:
        return "the settled frame equals the first: no surface appeared", None, None
    box = bounds(settled)
    if min(box[2] - box[0], box[3] - box[1]) + 1 < SMALLEST:
        return f"the settled frame changes only {box}: no surface appeared", None, box
    if len(settled) * 4 > -(-width // TILE) * -(-height // TILE) * 3:
        return "the settled frame leaves less than a quarter of the output free: hardly a frame could stray", None, box
    for file in files[1:-1]:
        stray = changed(first, file.read_bytes(), width, height) - settled
        if stray:
            return f"{file.name} draws at {bounds(stray)}, where nothing settles", file, box
    return None, None, box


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
    if frame or settled:
        Path(argv[3]).write_bytes(png((frame or files[-1]).read_bytes(), width, height))
    if wrong:
        print(f"FAIL {wrong}", file=sys.stderr)
        return 1
    print(f"{len(files)} frames, each where the surfaces of {settled} settle")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
