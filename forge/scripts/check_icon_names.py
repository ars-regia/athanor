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
    """The index.theme of the first root that has one within MAX_INDEX_FILE bytes, as Sal's
    IconTheme::index reads it; undecodable UTF-8 raises where Sal skips the theme."""
    for root in icon_roots:
        path = pathlib.Path(root) / theme / "index.theme"
        if path.is_file() and path.stat().st_size <= MAX_INDEX_FILE:
            return path.read_bytes().decode("utf-8").removeprefix("\ufeff")
    return None


# The bounds and the caps of athanor-sal's icon.rs (SIZES, SCALES, THRESHOLDS, MAX_DIRECTORIES,
# MAX_INDEX_FILE).
SIZES, SCALES, THRESHOLDS = range(1, 4097), range(1, 17), range(0, 4097)
MAX_DIRECTORIES = 1024
MAX_INDEX_FILE = 1 << 20
INTEGER = re.compile(r"[+-]?[0-9]+")
# Rust's str::trim strips Unicode White_Space, which Python's str.strip widens with \x1c-\x1f.
WHITE_SPACE = "\t\n\x0b\x0c\r \x85\xa0\u1680" + "".join(map(chr, range(0x2000, 0x200B)))
WHITE_SPACE += "\u2028\u2029\u202f\u205f\u3000"


def trim(text):
    return text.strip(WHITE_SPACE)


def icon_theme_keys(text):
    """(Inherits, directories) as Sal's Index::parse reads them: the first group of each name,
    the first key of each name, the first MAX_DIRECTORIES subdirectories of Directories and
    ScaledDirectories, kept when their group has a Size in SIZES and a Scale, MinSize, MaxSize and
    Threshold that are absent or numbers within their bounds."""
    groups, current = {}, None
    # Rust's str::lines splits at \n only (a \r before it is trimmed), unlike splitlines.
    for line in (trim(line) for line in text.split("\n")):
        if line.startswith("[") and line.endswith("]"):
            current = groups.get(line[1:-1])
            if current is None:
                current = groups[line[1:-1]] = {}
            else:
                current = {}  # a repeated group is ignored
        elif current is not None and "=" in line:
            key, value = line.split("=", 1)
            current.setdefault(trim(key), trim(value))

    def listed(key):
        values = groups.get("Icon Theme", {}).get(key, "")
        return [trim(v) for v in values.split(",") if trim(v)]

    def number(keys, name, default, bounds):
        if name not in keys:
            return default
        value = keys[name]
        return int(value) if INTEGER.fullmatch(value) and int(value) in bounds else None

    def valid(keys):
        size = number(keys, "Size", None, SIZES)
        return size is not None and None not in (
            number(keys, "Scale", 1, SCALES),
            number(keys, "MinSize", size, SIZES),
            number(keys, "MaxSize", size, SIZES),
            number(keys, "Threshold", 2, THRESHOLDS),
        )

    subdirectories = [
        d
        for d in listed("Directories") + listed("ScaledDirectories")
        if ".." not in pathlib.PurePath(d).parts and not d.startswith("/")
    ][:MAX_DIRECTORIES]
    directories = [d for d in subdirectories if d in groups and valid(groups[d])]
    inherits = [name for name in listed("Inherits") if is_name(name)]
    return inherits, directories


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
    """Whether the file Sal would pick can be drawn: non-empty, after following a symlink."""
    return path.stat().st_size > 0


def candidate(icon_roots, theme, directory, name):
    """The file of Sal's file_in: the first root, then png before svg, whose path is a file."""
    for root in icon_roots:
        for extension in EXTENSIONS:
            path = pathlib.Path(root) / theme / directory / f"{name}.{extension}"
            if path.is_file():
                return path
    return None


def resolves(icon_roots, order, name):
    for theme, directories in order:
        for directory in directories:
            path = candidate(icon_roots, theme, directory, name)
            if path is not None and usable(path):
                return True
    return False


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
