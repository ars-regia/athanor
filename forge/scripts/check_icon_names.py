#!/usr/bin/python3
"""Fail when a `-symbolic` icon name that Athanor's Rust sources look up does not resolve in the
Adwaita chain (#1604): Sal draws application-x-executable-symbolic for a missing name, so the eye
cannot tell.

Usage: check_icon_names.py [SOURCE_ROOT [ICON_ROOT...]]
SOURCE_ROOT defaults to the repository root, ICON_ROOT to /usr/share/icons. system/check-image-icons.sh
runs it inside a built image.

What counts as resolved is set out at problems().
"""

import pathlib
import re
import sys

NAME = re.compile(r'"([a-z0-9][a-z0-9.+_-]*-symbolic)"')
SOURCE_DIRS = ("forge/specs", "system")
THEME = "Adwaita"
EXTENSIONS = ("png", "svg")


def names(root):
    """The -symbolic literals of the .rs files under each SOURCE_DIRS entry; a ValueError when
    an entry has no .rs file or no name, so a partial scan cannot pass."""
    found = set()
    for sub in SOURCE_DIRS:
        part = set()
        files = list((pathlib.Path(root) / sub).rglob("*.rs"))
        for path in files:
            part.update(NAME.findall(path.read_text(errors="replace")))
        if not part:
            raise ValueError(
                f"no -symbolic name in {len(files)} .rs files under {root}/{sub}"
            )
        found |= part
    return found


def is_name(name):
    return bool(name) and name not in (".", "..") and "/" not in name


def index_text(icon_roots, theme):
    """The index.theme of the first root that has one, as Sal's IconTheme::index reads it."""
    for root in icon_roots:
        path = pathlib.Path(root) / theme / "index.theme"
        if path.is_file():
            return path.read_text(encoding="utf-8").removeprefix("\ufeff")
    return None


def icon_theme_keys(text):
    """(Inherits, directories): the Icon Theme keys, and the Directories and ScaledDirectories
    that have a group of their own and stay inside the theme."""
    groups, current = {}, None
    for line in (line.strip() for line in text.splitlines()):
        if line.startswith("[") and line.endswith("]"):
            current = groups.setdefault(line[1:-1], {})
        elif current is not None and "=" in line:
            key, value = line.split("=", 1)
            current.setdefault(key.strip(), value.strip())

    def listed(key):
        values = groups.get("Icon Theme", {}).get(key, "")
        return [v.strip() for v in values.split(",") if v.strip()]

    directories = [
        d
        for d in listed("Directories") + listed("ScaledDirectories")
        if d in groups
        and ".." not in pathlib.PurePath(d).parts
        and not d.startswith("/")
    ]
    return listed("Inherits"), directories


def chain(icon_roots):
    """[(theme, directories)] in Sal's order: the theme, what it inherits depth first and once
    each, hicolor last. Stricter than Sal, which skips a theme without an index: a ValueError
    when Adwaita or a theme it inherits has none."""
    order, seen, pending = [], set(), [THEME]
    while pending:
        theme = pending.pop()
        if not is_name(theme) or theme in seen:
            continue
        seen.add(theme)
        text = index_text(icon_roots, theme)
        if text is None:
            raise ValueError(
                f"theme {theme} has no index.theme under {list(icon_roots)}"
            )
        inherits, directories = icon_theme_keys(text)
        pending.extend(reversed(inherits))
        order.append((theme, directories))
    if "hicolor" not in seen:
        text = index_text(icon_roots, "hicolor")
        if text is None:
            raise ValueError(
                f"theme hicolor has no index.theme under {list(icon_roots)}"
            )
        order.append(("hicolor", icon_theme_keys(text)[1]))
    return order


def usable(path):
    """A non-empty regular file, after following a symlink; a broken link or empty file is not."""
    return path.is_file() and path.stat().st_size > 0


def resolves(icon_roots, order, name):
    return any(
        usable(pathlib.Path(root) / theme / directory / f"{name}.{extension}")
        for theme, directories in order
        for directory in directories
        for root in icon_roots
        for extension in EXTENSIONS
    )


def problems(root, icon_roots):
    """What is wrong. An icon resolves like Sal's IconTheme::lookup, but at any size: a file
    `NAME.png` or `NAME.svg` in a directory that the index.theme of the theme, of what it inherits
    or of hicolor lists in Directories or ScaledDirectories (Sal's final scan of loose files in
    the roots is not followed). Names built at run time (format!) are not seen."""
    try:
        wanted = names(root)
        order = chain(icon_roots)
    except ValueError as error:
        return [str(error)]
    return [
        f"{name}: not in {THEME}, its Inherits or hicolor"
        for name in sorted(wanted)
        if not resolves(icon_roots, order, name)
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
