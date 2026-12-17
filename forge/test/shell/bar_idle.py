#!/usr/bin/python3
"""bar_idle.py <client>... - the bar and the dock draw nothing between their sources' changes
(#1765, #2034).

Runs as scene.sh's RIG_HOLD under athanor-sulphur, whose log holds a report of every client's
commits each REPORT_EVERY seconds (`headless.rs`, "frame times"), beside the test window of
bar_session.py --window and the dock. Two reports are judged, each the second after its phase
began, so that its whole window falls in the phase:

- at rest (#1765): a bar that commits at every frame callback shows about 60 a second;
- with the test window retitled once a second (#2034): the title reaches only a button's
  accessible name and tooltip, so it draws nothing. The window's own surface must commit
  in that report, or the stimulus did not run.

A report counts, as `frames=`, the intervals between a surface's commits. Each fails if a
surface of athanor-bar shows more than one interval in the report, or one of athanor-dock
any: the clock shows the minute, the bar's fastest source, and a report's 10 s hold at most
one of its ticks; the dock shows no time. A surface with no interval in a report has no
line there and is forgotten with its last commit (`headless.rs`), so its first commit in the
next report starts no interval: it may commit once more than its limit, never fewer. The
bar's processor time over the retitles is printed. Last, a node named with the last title
must be in the accessibility tree of each <client> named, the ones that show running
entries (AT-SPI).
"""

import os
import re
import subprocess
import sys
import time
from pathlib import Path

from atspi_check import collect, find_application

# headless.rs, REPORT_EVERY.
REPORT_SECONDS = 10
# The `frames=`, intervals between commits, a surface of each client may show in one report.
LIMITS = {"athanor-bar": 1, "athanor-dock": 0}
# The test window commits once per retitle; half of them proves the stimulus ran.
STIMULUS_MIN = REPORT_SECONDS // 2
WINDOW = "cc_window.py 1"
TITLE_FILE = Path("/tmp/cc-window-1.title")
ANSI = re.compile(r"\x1b\[[0-9;]*m")
REPORT = "frame times: outputs drawn"
COMMITS = "frame times: a client's commits"
FRAMES = re.compile(r"\bframes=(\d+)")
PID = re.compile(r"\bpid=Some\((\d+)\)")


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


def frames(line):
    return int(FRAMES.search(line).group(1))


def of(report, pid):
    """The lines of `report` for the surfaces of the client `pid`."""
    return [
        line for line in report if (m := PID.search(line)) and int(m.group(1)) == pid
    ]


def busy(report, limits):
    """The lines of `report` whose surface's `frames=` exceeds its client's limit; `limits`
    maps a pid to it."""
    return [
        line
        for pid, limit in limits.items()
        for line in of(report, pid)
        if frames(line) > limit
    ]


START_SECONDS = 20


def pid_of(*pattern):
    """The pid pgrep finds for `pattern`, or None for none."""
    found = subprocess.run(
        ["pgrep", *pattern], capture_output=True, text=True
    ).stdout.split()
    return int(found[0]) if found else None


def cpu_ticks(pid):
    """The processor time of `pid` so far, in clock ticks: utime and stime of /proc/<pid>/stat."""
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return int(fields[11]) + int(fields[12])


def retitle(number):
    """Gives the test window the title `retitle-<number>`, which it reads at SIGUSR1."""
    title = f"retitle-{number}"
    TITLE_FILE.write_text(title, encoding="utf-8")
    subprocess.run(["pkill", "-USR1", "-f", WINDOW], check=True)
    return title


def judged(log, tick=lambda: None):
    """The second report from now, whose whole window falls after this call, calling `tick`
    once a second while it waits; None past the deadline."""
    start = len(reports(log.read_text(errors="replace")))
    deadline = time.monotonic() + 2 * REPORT_SECONDS + 5
    while len(reports(log.read_text(errors="replace"))) < start + 2:
        if time.monotonic() > deadline:
            return None
        tick()
        time.sleep(1)
    # The report's lines follow its first one at once.
    time.sleep(1)
    return reports(log.read_text(errors="replace"))[start + 1]


def named(app_name, suffix, seconds=10):
    """Whether a node of `app_name`'s accessibility tree has a name ending with `suffix`
    within `seconds`."""
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    app = find_application(Atspi, app_name)
    if app is None:
        print(
            f"bar_idle: no application named {app_name!r} on the accessibility bus",
            file=sys.stderr,
        )
        return False
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if collect(app, lambda node: (node.get_name() or "").endswith(suffix)):
            return True
        time.sleep(0.5)
    return False


def judge(phase, report, limits):
    """Prints `report`'s lines; false when a surface's `frames=` exceeds its limit there."""
    for line in report:
        print(f"[{phase}] {line}")
    over = busy(report, limits)
    for line in over:
        print(f"bar_idle: {phase}: over the limit: {line}", file=sys.stderr)
    return not over


def main():
    if not set(sys.argv[1:]) <= set(LIMITS):
        print(__doc__, file=sys.stderr)
        return 2
    log = Path("/out") / f"{os.environ['RIG_TAG']}-compositor.log"
    # The dock and the window start after the bar's READY, and the window needs Python and GTK.
    deadline = time.monotonic() + START_SECONDS
    while True:
        pids = {name: pid_of("-x", name) for name in LIMITS}
        window_pid = pid_of("-f", WINDOW)
        if all(pids.values()) and window_pid is not None or time.monotonic() > deadline:
            break
        time.sleep(0.5)
    missing = [name for name, pid in pids.items() if pid is None]
    if missing or window_pid is None:
        print(f"bar_idle: not running: {missing or WINDOW}", file=sys.stderr)
        return 1
    limits = {pid: LIMITS[name] for name, pid in pids.items()}
    late = f"bar_idle: no two reports in {2 * REPORT_SECONDS + 5} s; see {log}"

    rest = judged(log)
    if rest is None:
        print(late, file=sys.stderr)
        return 1
    # A commit line from any client proves that the log marks commits as this script finds them.
    if not any(reports(log.read_text(errors="replace"))):
        print(f"bar_idle: no client's commits in the log; see {log}", file=sys.stderr)
        return 1
    ok = judge("at rest", rest, limits)

    titles = []

    def tick():
        titles.append(retitle(len(titles) + 1))

    bar = pids["athanor-bar"]
    before, started = cpu_ticks(bar), time.monotonic()
    report = judged(log, tick)
    used, seconds = cpu_ticks(bar) - before, time.monotonic() - started
    if report is None:
        print(late, file=sys.stderr)
        return 1
    percent = 100 * used / os.sysconf("SC_CLK_TCK") / seconds
    print(
        f"bar_idle: athanor-bar used {percent:.2f}% of a processor over {seconds:.1f} s spanning the retitles"
    )
    if not any(frames(line) >= STIMULUS_MIN for line in of(report, window_pid)):
        print(
            "bar_idle: the test window did not commit its retitles; the stimulus did not run",
            file=sys.stderr,
        )
        return 1
    ok &= judge("retitled once a second", report, limits)

    # entries.rs, entry_label: "<app>: <title>" for an entry with one titled window.
    suffix = f": {titles[-1]}"
    for app_name in sys.argv[1:]:
        if named(app_name, suffix):
            print(f"bar_idle: {app_name} names a node with the window's last title")
        else:
            print(
                f"bar_idle: no node of {app_name} is named '...{suffix}' after the retitles",
                file=sys.stderr,
            )
            ok = False
    if not ok:
        return 1
    print(
        f"bar_idle: in {REPORT_SECONDS} s, at rest and retitled, no surface of the bar showed "
        f"more than {LIMITS['athanor-bar']} interval between commits, nor one of the dock any"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
