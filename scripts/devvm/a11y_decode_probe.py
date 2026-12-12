#!/usr/bin/python3
"""a11y_decode_probe.py DROPIN: whether a process confined by Orca's drop-in still decodes the
images GTK draws (doc_accessibility.md AX4 as amended on 2026-12-10, D1 of #1599).

GTK 4.24 and GdkPixbuf 2.44 decode images through glycin, which runs each loader in a bubblewrap
sandbox of its own user namespace. Orca runs GTK in its own process, so DROPIN's
RestrictNamespaces=yes and SystemCallFilter= reach glycin too. Two rows, each a transient user
unit that decodes a PNG and an SVG icon through Gly, GdkPixbuf and GdkTexture:

- shipped: DROPIN's [Service] lines. glycin cannot start bubblewrap and runs its loaders without
  it, inside the unit's own limits, which the probe records.
- stock: no line, the baseline.

It prints one line per decode and whether glycin had its sandbox, and exits non-zero when a
decode fails in either row. Run it as the session's user, with a per-user manager.
"""

import pathlib
import subprocess
import sys

UNSANDBOXED = "Glycin running without sandbox"


def decode(paths):
    import gi

    gi.require_version("Gly", "2")
    gi.require_version("GdkPixbuf", "2.0")
    gi.require_version("Gdk", "4.0")
    from gi.repository import Gdk, GdkPixbuf, Gio, Gly

    readers = {
        "gly": lambda p: Gly.Loader.new(Gio.File.new_for_path(p)).load().next_frame(),
        "pixbuf": GdkPixbuf.Pixbuf.new_from_file,
        "texture": Gdk.Texture.new_from_filename,
    }
    failed = 0
    for path in paths:
        for name, read in readers.items():
            try:
                image = read(path)
                print(f"  {name} {path}: {image.get_width()}x{image.get_height()}")
            except Exception as error:  # every reader raises GLib.Error, Gly's its own
                failed += 1
                print(f"  {name} {path}: FAIL {error}")
    return 1 if failed else 0


def properties(dropin):
    lines, section = [], None
    for line in pathlib.Path(dropin).read_text().splitlines():
        line = line.strip()
        if line.startswith("["):
            section = line
        elif section == "[Service]" and "=" in line and not line.startswith("#"):
            lines += ["-p", line]
    if not lines:
        raise SystemExit(f"{dropin} sets no [Service] line")
    return lines


def icons():
    root = pathlib.Path("/usr/share/icons/hicolor")
    found = [
        next(iter(sorted(root.glob(f"*/apps/*.{kind}"))), None)
        for kind in ("png", "svg")
    ]
    if None in found:
        raise SystemExit(f"no PNG or SVG icon under {root}")
    return [str(path) for path in found]


def row(name, props, paths):
    run = subprocess.run(
        [
            "systemd-run",
            "--user",
            "--wait",
            "--pipe",
            "--quiet",
            *props,
            sys.executable,
            "-I",
            __file__,
            "--decode",
            *paths,
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    # The decoder prints a line per decode; with none, it never reached glycin, so say nothing.
    sandbox = "n/a" if not run.stdout else "no" if UNSANDBOXED in run.stderr else "yes"
    print(f"{name}: exit {run.returncode}, glycin sandbox {sandbox}")
    print(run.stdout, end="")
    if run.returncode:
        print(run.stderr, end="")
    return run.returncode


def main(argv):
    if len(argv) > 1 and argv[1] == "--decode":
        return decode(argv[2:])
    if len(argv) != 2:
        print(__doc__.splitlines()[0], file=sys.stderr)
        return 2
    paths = icons()
    shipped = row("shipped", properties(argv[1]), paths)
    stock = row("stock", [], paths)
    return 1 if shipped or stock else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
