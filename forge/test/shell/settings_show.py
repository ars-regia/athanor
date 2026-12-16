#!/usr/bin/python3
"""settings_show.py <page> [--do <step>] [-- <command>...] - opens Settings on a page, as scene.sh's
RIG_HOLD, beside a Settings started by bar_session.py --client athanor-settings --unit.

It waits for READY=1, which Settings sends once it owns os.athanor.Settings1, calls
Show(page, {}) as the bar and the shell do (doc_settings.md SE4), and waits while the window
opens and draws. The capture follows, or the command, which it then runs in its place:
atspi_check.py reads the tree of the page it opened.

--do <step> drives the page into a state first, with no hook in Settings (SE25): `recording`
activates the capture of the first shortcut of the Keyboard page through AT-SPI, which records the
next combination; `refused` does that, then types Super+J through wtype (a tiling key, which the compositor leaves to the client on a
workspace that is not tiled), which the page refuses because Super+J is another binding's, and waits for the refusal on its row.
"""

import os
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from bar_session import READY_FILE  # noqa: E402

NAME = "os.athanor.Settings1"
PATH = "/os/athanor/Settings1"
# The window opens and draws its first frame in this time; Settings has no property to wait on.
DRAW = 3.0
# The first shortcut of the Keyboard page, the user's, named by its keys while it does not record.
CAPTURE = ("button", "Super+t")
# The refusal of Super+J on its row: every catalog, en, the rig's de and the pseudo-RTL one, puts the
# keys first and translates the rest, so the keys and the space after them name it in all three.
REFUSAL = "Super+j "
STEPS = ("recording", "refused")
TIMEOUT = 10


def parse(argv):
    """(page, step, command) from the arguments, or None when they are not a page, an optional
    `--do` with a step, and an optional `--` with a command after it."""
    if not argv or argv[0].startswith("-"):
        return None
    page, rest, step = argv[0], argv[1:], None
    if rest[:1] == ["--do"]:
        if len(rest) < 2 or rest[1] not in STEPS:
            return None
        step, rest = rest[1], rest[2:]
    if not rest:
        return page, step, []
    if rest[0] != "--" or len(rest) == 1:
        return None
    return page, step, rest[1:]


def wait_for(ready, seconds):
    deadline = time.monotonic() + seconds
    while not ready():
        if time.monotonic() > deadline:
            return False
        time.sleep(0.25)
    return True


def show(page):
    """Shows `page`; returns why it failed, or None."""
    if not wait_for(READY_FILE.exists, 20):
        return "Settings sent no READY=1"
    result = subprocess.run(
        ["busctl", "--user", "call", NAME, PATH, NAME, "Show", "sa{sv}", page, "0"],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        return f"Show({page!r}) failed: {result.stderr.strip()}"
    time.sleep(DRAW)
    return None


def named(node, wanted):
    """The first descendant of `node` whose role and name are `wanted`, or whose name starts with
    the string `wanted`, past the RIGHT-TO-LEFT OVERRIDE of the pseudo-RTL catalog."""
    from atspi_check import children

    for child in children(node):
        role_name = (child.get_role_name(), child.get_name())
        if role_name == wanted or (isinstance(wanted, str) and role_name[1].lstrip("\u202e").startswith(wanted)):
            return child
        if (found := named(child, wanted)) is not None:
            return found
    return None


def shown(app, wanted):
    """Whether `named(app, wanted)` finds a node. The refusal draws the page anew: a node that
    vanished during the walk is a tree in change, not shown yet, and the next poll walks it again."""
    from atspi_check import vanished

    try:
        return named(app, wanted) is not None
    except Exception as err:
        if not vanished(err):
            raise
        return False


def drive(step):
    """Takes the open page to `step`; returns why it failed, or None."""
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    from atspi_check import find_application
    from toolkit_space_check import focus, pump
    from orca_walk import wtype

    app = find_application(Atspi, "athanor-settings")
    if app is None:
        return "no athanor-settings on the accessibility bus"
    pump(GLib, TIMEOUT, lambda: named(app, CAPTURE) is not None)
    capture = named(app, CAPTURE)
    if capture is None or not focus(Atspi, GLib, capture):
        return f"{CAPTURE[1]!r} is missing or took no focus"
    capture.do_action(0)
    time.sleep(DRAW / 3)
    if step == "refused":
        typed = subprocess.run([*wtype(), "-M", "logo", "-k", "j", "-m", "logo"], check=False)
        if typed.returncode != 0:
            return "wtype failed on Super+J"
        if not pump(GLib, TIMEOUT, lambda: shown(app, REFUSAL)):
            return f"no {REFUSAL!r} on the page after Super+J"
    time.sleep(DRAW / 3)
    return None


def main(argv):
    parsed = parse(argv)
    if parsed is None:
        print(__doc__, file=sys.stderr)
        return 2
    page, step, command = parsed
    error = show(page) or (drive(step) if step else None)
    if error:
        print(f"FAIL {error}", file=sys.stderr)
        return 1
    print(f"Settings shows {page}")
    if command:
        os.execvp(command[0], command)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
