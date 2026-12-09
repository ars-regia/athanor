#!/usr/bin/python3
"""bar_idle.py - the bar at rest draws nothing between its sources' changes (#1765).

Runs as scene.sh's RIG_HOLD under athanor-sulphur, whose log holds a report of every client's
commits each REPORT_EVERY seconds (`headless.rs`, "frame times"). It waits for the second
report after its start, whose whole window falls in the hold, and fails if any surface
committed more than once per second there: the clock, which ticks once a second, is the
bar's fastest source. A bar that commits at every frame callback shows about 60 a second.
"""

import os
import re
import subprocess
import sys
import time
from pathlib import Path

# headless.rs, REPORT_EVERY.
REPORT_SECONDS = 10
# One commit per clock tick.
LIMIT = REPORT_SECONDS
ANSI = re.compile(r"\x1b\[[0-9;]*m")
REPORT = "frame times: outputs drawn"
COMMITS = "frame times: a client's commits"
FRAMES = re.compile(r"\bframes=(\d+)")


def reports(text):
    """The reports of `text`, a compositor log, oldest first: each the lines of its
    "a client's commits", without colour codes."""
    found = []
    for line in ANSI.sub("", text).splitlines():
        if REPORT in line:
            found.append([])
        elif COMMITS in line and found:
            found[-1].append(line)
    return found


def busy(report):
    """The lines of `report` whose surface committed more than LIMIT times."""
    return [line for line in report if int(FRAMES.search(line).group(1)) > LIMIT]


def main():
    log = Path("/out") / f"{os.environ['RIG_TAG']}-compositor.log"
    start = len(reports(log.read_text(errors="replace")))
    # The second report from here covers a window that began after the hold did.
    deadline = time.monotonic() + 2 * REPORT_SECONDS + 5
    while len(reports(log.read_text(errors="replace"))) < start + 2:
        if time.monotonic() > deadline:
            print(
                f"bar_idle: no two reports in {2 * REPORT_SECONDS + 5} s; see {log}",
                file=sys.stderr,
            )
            return 1
        time.sleep(1)
    # The report's lines follow its first one at once.
    time.sleep(1)
    seen = reports(log.read_text(errors="replace"))
    # The bar's first frames prove that the log names commits as this script reads them.
    if not any(seen):
        print(f"bar_idle: no client's commits in the log; see {log}", file=sys.stderr)
        return 1
    if subprocess.run(
        ["pgrep", "-x", "athanor-bar"], stdout=subprocess.DEVNULL
    ).returncode:
        print("bar_idle: athanor-bar is not running", file=sys.stderr)
        return 1
    window = seen[start + 1]
    for line in window:
        print(line)
    over = busy(window)
    if over:
        print(
            f"bar_idle: a surface committed more than {LIMIT} times in {REPORT_SECONDS} s at rest",
            file=sys.stderr,
        )
        return 1
    print(
        f"bar_idle: at rest, no surface committed more than {LIMIT} times in {REPORT_SECONDS} s"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
