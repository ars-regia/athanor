#!/usr/bin/python3
"""settings_show.py <page> [-- <command>...] - opens Settings on a page, as scene.sh's RIG_HOLD,
beside a Settings started by bar_session.py --client athanor-settings --unit.

It waits for READY=1, which Settings sends once it owns os.athanor.Settings1, calls
Show(page, {}) as the bar and the shell do (doc_settings.md SE4), and waits while the window
opens and draws. The capture follows, or the command, which it then runs in its place:
atspi_check.py reads the tree of the page it opened.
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


def parse(argv):
    """(page, command) from the arguments, or None when they are not a page and an optional
    `--` with a command after it."""
    if not argv or argv[0].startswith("-"):
        return None
    if len(argv) == 1:
        return argv[0], []
    if argv[1] != "--" or len(argv) == 2:
        return None
    return argv[0], argv[2:]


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


def main(argv):
    parsed = parse(argv)
    if parsed is None:
        print(__doc__, file=sys.stderr)
        return 2
    page, command = parsed
    error = show(page)
    if error:
        print(f"FAIL {error}", file=sys.stderr)
        return 1
    print(f"Settings shows {page}")
    if command:
        os.execvp(command[0], command)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
