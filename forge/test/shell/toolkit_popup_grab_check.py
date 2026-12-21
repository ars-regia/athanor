#!/usr/bin/python3
"""toolkit_popup_grab_check.py - a menu whose items change keeps the grab of the click that opened
it (#2169), as a bar's popover rebuilt for high contrast.

Run as RIG_HOLD beside `athanor-sal-popup` under athanor-sulphur, nested in sway: sway's virtual
pointer reaches the compositor as a mouse, whose presses a grab may name. A window of another
client stands on the output, clear of the dock and its menus. The menu's item
"More" opens a longer menu in its place once the click is over, with no press left to name:

- a click on the other client's window closes the longer menu, by the compositor's popup_done;
- Escape closes it;
- opened by an assistive technology, with no press, neither menu takes a grab.
"""

import math
import os
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from atspi_check import collect, find_application  # noqa: E402
from orca_walk import wtype  # noqa: E402
from toolkit_popup_check import HEIGHT, POINTER, TOP, WIDTH, popups, rects  # noqa: E402

# The client's trace and its output, which scene.sh writes to one file.
LOG = Path("/out/toolkit-popup-grab-client.log")
# The trace of the other client, cc_window.py.
WINDOW_LOG = Path("/out/toolkit-popup-grab-window.log")
TIMEOUT = 10


def until(what, done):
    deadline = time.monotonic() + TIMEOUT
    while time.monotonic() < deadline:
        if done():
            print(f"PASS {what}")
            return
        time.sleep(0.2)
    raise SystemExit(f"FAIL {what}: {menus()[-2:]}")


def log():
    return LOG.read_text(encoding="utf-8", errors="replace")


def entered_in(trace):
    """Whether the pointer came onto a surface of the client whose trace this is."""
    return any(
        "wl_pointer#" in line and ".enter(" in line for line in trace.splitlines()
    )


def menus():
    """The menus the client opened, above their button; its tooltips open under it."""
    return [
        p
        for p in popups(log().splitlines())
        if p["positioner"].get("set_anchor") == (TOP,)
    ]


def height():
    """The height of the menu open, 0 with none."""
    last = menus()[-1:]
    if not last or last[0]["destroyed"] or last[0]["position"] is None:
        return 0
    return last[0]["position"][3]


class Pointer:
    """The virtual pointer on sway, whose output the nested compositor's window fills."""

    def __init__(self, display):
        self.process = subprocess.Popen(
            ["env", f"WAYLAND_DISPLAY={display}", POINTER],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )

    def send(self, command):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        if self.process.stdout.readline().strip() != "ok":
            raise SystemExit(f"FAIL the pointer refused {command!r}")

    def click(self, x, y):
        self.send(f"move {int(x)} {int(y)}")
        self.send("click 272")


def find_window(pointer):
    """A point of the other client's window, which the compositor places where it likes."""
    for y in range(50, HEIGHT - 250, 100):
        for x in range(50, WIDTH, 100):
            pointer.send(f"move {x} {y}")
            time.sleep(0.05)
            if entered_in(WINDOW_LOG.read_text(encoding="utf-8", errors="replace")):
                print(f"PASS the other client's window is at {x}, {y}")
                return x, y
    raise SystemExit("FAIL the pointer found no window of the other client")


def activate(app, Atspi, role, name):
    """Activates the widget through AT-SPI, as a screen reader does."""

    def found():
        return collect(
            app,
            lambda node: (
                node.get_role_name() == role
                and node.get_name() == name
                and node.get_state_set().contains(Atspi.StateType.SHOWING)
            ),
        )

    until(f"{name} shows on the accessibility bus", found)
    found()[0].do_action(0)


def main(display):
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    until(
        "the client drew its surface",
        lambda: {"surface", "button", "more"} <= rects(log()).keys(),
    )
    r = rects(log())
    left = (WIDTH - math.ceil(r["surface"][2])) // 2
    top = HEIGHT - math.ceil(r["surface"][3])

    def middle(name, x=0, y=0):
        rx, ry, rw, rh = r[name]
        return left + x + rx + rw / 2, top + y + ry + rh / 2

    pointer = Pointer(display)
    try:

        def entered():
            # The compositor gains its mouse with the virtual pointer, and binds it after the
            # first motion: a press before that is lost.
            pointer.send("move 1 1")
            x, y = middle("button")
            pointer.send(f"move {int(x)} {int(y)}")
            return entered_in(log())

        until("the pointer reaches the dock", entered)

        def lengthen():
            """Opens the menu by a click on the button and the longer one by a click on More."""
            pointer.click(*middle("button"))
            until("a click on the button opens the menu", lambda: height() > 0)
            short = height()
            if not menus()[-1]["grab"]:
                raise SystemExit("FAIL the menu a click opens takes no grab")
            pointer.click(*middle("more", *menus()[-1]["position"][:2]))
            until("More opens a longer menu in its place", lambda: height() > short)

        window = find_window(pointer)
        lengthen()
        pointer.click(*window)
        until(
            "a click on another client's window closes the longer menu",
            lambda: menus()[-1]["done"] and menus()[-1]["destroyed"],
        )

        lengthen()
        subprocess.run([*wtype(), "-k", "Escape"], check=True)
        until("Escape closes the longer menu", lambda: menus()[-1]["destroyed"])

        before = len(menus())
        app = find_application(Atspi, "athanor-sal-popup")
        activate(app, Atspi, "button", "Files")
        until("an assistive technology opens the menu", lambda: height() > 0)
        short = height()
        activate(app, Atspi, "menu item", "More")
        until("and the longer one in its place", lambda: height() > short)
        if any(menu["grab"] for menu in menus()[before:]):
            raise SystemExit("FAIL a menu opened with no press took a grab")
        print("PASS neither takes a grab")
    finally:
        pointer.process.terminate()


if __name__ == "__main__":
    sys.exit(main(os.environ["RIG_PARENT_DISPLAY"]))
