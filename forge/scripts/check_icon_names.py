#!/usr/bin/python3
"""Fail when a `-symbolic` icon name that Athanor's Rust sources look up does not resolve in the
Adwaita chain (#1604): Sal draws application-x-executable-symbolic for a missing name, so the eye
cannot tell.

Usage: check_icon_names.py [SOURCE_ROOT [ICON_ROOT...]]
SOURCE_ROOT defaults to the repository root, ICON_ROOT to /usr/share/icons. system/check-image-icons.sh
runs it inside a built image.

A name resolves in Adwaita, then each theme its index.theme inherits (depth first), then hicolor,
as athanor-sal's IconTheme::lookup does. A name built at run time (format!) is invisible here.
"""

import pathlib
import re
import sys

NAME = re.compile(r'"([a-z0-9][a-z0-9.+_-]*-symbolic)"')
SOURCE_DIRS = ("forge/specs", "system")
THEME = "Adwaita"
LAST = "hicolor"


def names(root):
    found = set()
    for sub in SOURCE_DIRS:
        for path in (pathlib.Path(root) / sub).rglob("*.rs"):
            found.update(NAME.findall(path.read_text(errors="replace")))
    return found


def theme_dir(icon_roots, theme):
    for root in icon_roots:
        if (pathlib.Path(root) / theme / "index.theme").is_file():
            return pathlib.Path(root) / theme
    return None


def chain(icon_roots, theme=THEME, seen=None):
    """[(theme, dir)] in lookup order; raises ValueError when a theme in the chain has no index."""
    seen = [] if seen is None else seen
    if theme in [t for t, _ in seen]:
        return seen
    directory = theme_dir(icon_roots, theme)
    if directory is None:
        raise ValueError(f"theme {theme} has no index.theme under {list(icon_roots)}")
    seen.append((theme, directory))
    inherits = re.search(
        r"^Inherits=(.*)$", (directory / "index.theme").read_text(), re.M
    )
    for parent in inherits.group(1).split(",") if inherits else []:
        if parent.strip() != LAST:
            chain(icon_roots, parent.strip(), seen)
    if theme == THEME:
        chain(icon_roots, LAST, seen)
    return seen


def stems(directory):
    out = set()
    for path in directory.rglob("*"):
        if path.suffix in (".svg", ".png"):
            out.add(path.name.removesuffix(path.suffix).removesuffix(".symbolic"))
    return out


def problems(root, icon_roots):
    wanted = names(root)
    if not wanted:
        return [
            f"no -symbolic name found under {root}: the pattern or the path is broken"
        ]
    try:
        available = set().union(*(stems(d) for _, d in chain(icon_roots)))
    except ValueError as error:
        return [str(error)]
    return [
        f"{name}: not in {THEME}, its Inherits or {LAST}"
        for name in sorted(wanted)
        if name not in available
    ]


def main(argv):
    root = (
        argv[1] if len(argv) > 1 else str(pathlib.Path(__file__).resolve().parents[2])
    )
    icon_roots = argv[2:] or ["/usr/share/icons"]
    found = problems(root, icon_roots)
    for line in found:
        print(line, file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
