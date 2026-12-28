#!/usr/bin/python3
"""control_center_e2e.py - where athanor-control-center opens, and how soon (doc_control_center.md
CC9, acceptance 1). RIG_HOLD of a scene under athanor-sulphur on two headless outputs of 1280 by
800, whose client is a window on the first one.

The control center runs as its unit (start_e2e.py's Start) and is called on the session bus as the
bar's button calls it. Its surfaces, their output and the time of their frames are read in its
WAYLAND_DEBUG trace. Each expectation is printed; the script exits 1 if one fails.

- Hidden, it has no surface at all.
- It opens on the output of the last press, though the active window is on the other one.
- Show("") with a page on the screen goes back to the panel.
- A press outside the panel closes it and leaves nothing on the screen.
- From the call to the first frame of the panel, 100 ms at the 95th percentile.
"""

import math
import re
import subprocess
import sys
import time
from pathlib import Path

from gi.repository import Gio, GLib

from lock_e2e import STAMP, WRAP, stamp
from start_e2e import Start
from switcher_e2e import IN_UNIT, expect, failures, until

NAME = "os.athanor.ControlCenter1"
PATH = "/os/athanor/ControlCenter1"
OUTPUTS = ("headless-0", "headless-1")
# A point of each output away from the panel's corner, in the pointer's extent over both.
AWAY = ((320, 700), (960, 700))
MADE = re.compile(
    r"-> zwlr_layer_shell_v1@\d+\.get_layer_surface\(zwlr_layer_surface_v1@(\d+), wl_surface@(\d+)"
)
# A buffer as large as the output: the panel's surface covers it.
BUFFER = re.compile(r"\.create_buffer\(wl_buffer@(\d+), \d+, 1280, 800,")
OPENINGS = 20
LIMIT = 100


class Pointer:
    """athanor-sal-pointer, as the unit that the compositor's allow-list grants it."""

    def __init__(self):
        self.process = subprocess.Popen(
            [IN_UNIT, "rig-pointer.service", "/out/bin/athanor-sal-pointer"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )

    def press(self, output):
        x, y = AWAY[output]
        for command in (f"move {x} {y}", "click 272"):
            print(command, file=self.process.stdin, flush=True)
            if self.process.stdout.readline().strip() != "ok":
                sys.exit(f"control_center_e2e.py: the pointer refused {command!r}")


class Center:
    def __init__(self):
        self.start = Start("control-center", "athanor-control-center.service")
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)

    def call(self, method, page=None):
        arguments = None if page is None else GLib.Variant("(s)", (page,))
        self.bus.call_sync(
            NAME,
            PATH,
            NAME,
            method,
            arguments,
            None,
            Gio.DBusCallFlags.NONE,
            5000,
            None,
        )

    def is_open(self):
        return self.bus.call_sync(
            NAME,
            PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            GLib.Variant("(ss)", (NAME, "Open")),
            GLib.VariantType("(v)"),
            Gio.DBusCallFlags.NONE,
            5000,
            None,
        ).unpack()[0]

    def surfaces(self):
        """How many layer surfaces it has now."""
        log = self.start.log()
        return len(MADE.findall(log)) - len(
            re.findall(r"-> zwlr_layer_surface_v1@\d+\.destroy\(", log)
        )

    def frame(self, seen):
        """The surface and the stamp of the first frame of the panel in the trace after `seen`."""
        buffers = set()
        attached = None
        for line in self.start.log()[seen:].splitlines():
            if made := BUFFER.search(line):
                buffers.add(made[1])
            elif shown := re.search(
                r"-> wl_surface@(\d+)\.attach\(wl_buffer@(\d+),", line
            ):
                if shown[2] in buffers:
                    attached = shown[1]
            elif attached and f"-> wl_surface@{attached}.commit()" in line:
                at = STAMP.match(line)
                return attached, int(at[1]) * 1000 + int(at[2])
        return None

    def output(self, surface):
        """The connector of the output `surface` entered last since `show`: a closed surface's
        number is given again."""
        log = self.start.log()
        entered = re.findall(
            rf"<- wl_surface@{surface}\.enter, \(wl_output@(\d+)\)", log[self.seen :]
        )
        if not entered:
            return None
        names = re.findall(
            rf'<- wl_output@{entered[-1]}\.name, \(Some\("([^"]+)"\)\)', log
        )
        return names[-1] if names else None

    def show(self, page=""):
        """Shows `page` from hidden: its surface, and the milliseconds to its first frame."""
        seen = self.seen = len(self.start.log())
        asked = stamp()
        self.call("Show", page)
        if not until(lambda: self.frame(seen), 5):
            sys.exit(
                f"control_center_e2e.py: no frame of the panel; see {self.start.trace}"
            )
        surface, at = self.frame(seen)
        return surface, (at - asked) % WRAP / 1000

    def hide(self):
        self.call("Toggle")
        until(lambda: not self.is_open(), 5)


def picture(output):
    """`output` as the compositor draws it; equal pictures are equal bytes (-strip: no date)."""
    path = Path(f"/out/control-center-e2e-{output}.png")
    subprocess.run(
        [IN_UNIT, "rig-grim.service", "/usr/bin/grim", "-o", output, str(path)],
        check=True,
        timeout=10,
    )
    return subprocess.run(
        ["magick", str(path), "-strip", "png:-"],
        check=True,
        capture_output=True,
        timeout=10,
    ).stdout


def settled(output):
    """The picture of `output` once two in a row are equal."""
    last = [picture(output)]

    def same():
        last.append(picture(output))
        return last[-1] == last[-2]

    expect(f"the picture of {output} settles", until(same, 10))
    return last[-1]


def main():
    pointer, center = Pointer(), Center()
    expect(
        "it is ready within 5 s",
        until(center.start.ready, 5),
        center.start.log()[-2000:],
    )
    expect(
        "hidden, it has no surface for a second",
        until(lambda: center.surfaces() == 0, 3)
        and not until(lambda: center.surfaces() != 0, 1),
        center.surfaces(),
    )

    pointer.press(1)
    empty = settled(OUTPUTS[1])
    surface, _ = center.show()
    entered = until(lambda: center.output(surface) == OUTPUTS[1], 3)
    expect(
        "after a press on the second output, it opens there",
        entered,
        center.output(surface),
    )
    if entered:
        panel = settled(OUTPUTS[1])
        center.call("Show", "network")
        expect(
            "a page takes the panel's place",
            until(lambda: picture(OUTPUTS[1]) != panel, 5),
        )
        center.call("Show", "")
        expect(
            "asked for the panel, it leaves the page",
            until(lambda: picture(OUTPUTS[1]) == panel, 5),
        )
        pointer.press(1)
        expect(
            "a press outside the panel closes it",
            until(lambda: not center.is_open(), 5),
        )
        expect("nothing of it stays", until(lambda: picture(OUTPUTS[1]) == empty, 5))
    else:
        center.hide()

    pointer.press(0)
    surface, _ = center.show()
    expect(
        "after a press on the first output, it opens there",
        until(lambda: center.output(surface) == OUTPUTS[0], 3),
        center.output(surface),
    )
    center.hide()

    took = []
    for _ in range(OPENINGS):
        # The surface of the last opening is gone, and its processes rest.
        time.sleep(0.5)
        took.append(center.show()[1])
        center.hide()
    p95 = sorted(took)[math.ceil(0.95 * OPENINGS) - 1]
    print(f"from Show to the first frame, ms: {', '.join(f'{t:.1f}' for t in took)}")
    expect(f"the 95th percentile, {p95:.1f} ms, is within {LIMIT} ms", p95 <= LIMIT)
    expect(
        "it still runs",
        center.start.process.poll() is None,
        center.start.log()[-2000:],
    )
    center.start.close()
    pointer.process.terminate()
    pointer.process.wait(timeout=10)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
