#!/usr/bin/python3
"""dock_e2e.py - athanor-dock end to end in the rig, as scene.sh's RIG_HOLD, with the dock
started by bar_session.py --client athanor-dock --window --pinnable over the float preset:

- READY=1 reaches NOTIFY_SOCKET (Type=notify), and the dock is on the accessibility bus;
- the launcher, workspaces and application-library buttons show (BR7);
- the test window is a running application, and a second window groups under its button;
- the button's menu pins and unpins the app in the favourites file (BR7), and a change
  another writer makes to the file is followed live;
- the dock knob and the preset apply live: auto-hide leaves only the strip, none and the
  bar preset remove the island, a bottom panel stands the dock upright, and a broken
  document falls back to the vendor layout without stopping the dock;
- the toolkit dock (ATHANOR_DOCK_TOOLKIT=1) takes auto-hide as intellihide (doc_bar.md BR7):
  under cosmic-comp, which has no athanor_dock_overlap_v1, it stays; under athanor-sulphur,
  the scenarios of doc_shell_standard.md ST6 that need no pointer, a hidden dock being out
  of the accessibility tree, and Ctrl+Alt+Tab showing a hidden dock with its focus (AX7);
- the dock stays within 48 MB PSS at rest (acceptance item 17).

Dragging to reorder, the pointer on the auto-hide strip and the pointer resting on an
intellihidden dock's edge need a pointer the rig does not have: the unit tests of athanor-apps
and athanor-dock, and the dev VM, cover them.
"""

import os
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from atspi_check import collect, find_application  # noqa: E402
from bar_e2e import (  # noqa: E402
    alive,
    buttons,
    check,
    failures,
    favorites_file,
    favorites_text,
    menu_row_after,
    pss_kb,
    wait_for,
)
from bar_session import PID_FILE, READY_FILE  # noqa: E402
from dock_roundtrip import layout  # noqa: E402
from orca_walk import under_athanor, wtype  # noqa: E402

PSS_LIMIT_KB = 48 * 1024
WINDOW = "/repo/forge/test/shell/cc_window.py"
RUNNING_WINDOW_BUTTON = "CC Window: cc-window-1"
RUNNING_WINDOWS_BUTTON = "CC Window (2 windows)"
PINNED_ID = "org.athanor.CcWindow1.desktop"
BROKEN = "schema = 1\n[output"


def upright(app, Atspi):
    """Launcher above Applications, in one column: the dock stands vertically. WINDOW
    coordinates, because a Wayland client does not know where its surface is on screen;
    the edge itself (left, right in the -rtl cases) is proven by the goldens."""
    found = []
    for name in ("Launcher", "Applications"):
        match = buttons(app, Atspi, name)
        if not match:
            return False, f"no {name} button"
        found.append(match[0].get_extents(Atspi.CoordType.WINDOW))
    first, last = found
    detail = f"Launcher at ({first.x}, {first.y}), Applications at ({last.x}, {last.y})"
    return abs(first.x - last.x) <= 2 and last.y > first.y, detail


def focused(node, Atspi):
    """Whether `node` is a button that holds the keyboard's focus."""
    return node.get_role_name() == "button" and node.get_state_set().contains(
        Atspi.StateType.FOCUSED
    )


def cycle():
    """Ctrl+Alt+Tab, the keyboard's way between surfaces (AX7)."""
    subprocess.run(
        [*wtype(), "-M", "ctrl", "-M", "alt", "-k", "Tab", "-m", "alt", "-m", "ctrl"],
        check=True,
    )


def intellihide(app, Atspi, apply, shows, gone):
    """The toolkit dock under auto-hide, just applied: intellihide (doc_bar.md BR7; ST6)."""
    if not under_athanor():
        check(
            "auto-hide without athanor_dock_overlap_v1: the dock stays",
            not wait_for(gone("Launcher"), 3),
        )
        return
    check(
        "intellihide: with no window over it, the dock stays drawn",
        not wait_for(gone("Launcher"), 5),
    )
    # A maximised window covers the dock, which reserves no zone; its own app id, so that it
    # starts its own window. The window maps after Python and GTK start: 10 s to the hide.
    cover = subprocess.Popen(["python3", WINDOW, "3", "maximized"])
    check("intellihide: a window over the dock hides it", wait_for(gone("Launcher"), 10))
    # The dock is the one on-demand surface of the top layer here (AX7, #828): the cycle's first
    # step reaches it, hidden, and its second goes back to the window.
    cycle()
    check(
        "intellihide: Ctrl+Alt+Tab on the hidden dock shows it",
        wait_for(shows("Launcher"), 2),
    )
    check(
        "and Orca has it to speak: a button of the dock holds the focus",
        wait_for(lambda: bool(collect(app, lambda node: focused(node, Atspi))), 2),
    )
    cycle()
    check(
        "intellihide: the keyboard back on the window hides the dock",
        wait_for(gone("Launcher"), 2),
    )
    cover.terminate()
    cover.wait()
    check(
        "intellihide: the window gone, the dock shows within 2 s",
        wait_for(shows("Launcher"), 2),
    )
    apply(layout("float", "top", "visible"))
    cover = subprocess.Popen(["python3", WINDOW, "3", "maximized"])
    # The window's button rebuilds the island, whose buttons leave the tree for a moment: a
    # wait for the Launcher to go would catch that. Once the window is in, the dock is drawn.
    time.sleep(5)
    check(
        "visible: a window over the dock leaves it drawn",
        wait_for(shows("Launcher"), 2),
    )
    apply(layout("float", "top", "auto-hide"))
    check(
        "switching to auto-hide under a window hides the dock, as starting in it does",
        wait_for(gone("Launcher"), 3),
    )
    cover.terminate()
    cover.wait()
    check("and the window gone, the dock shows", wait_for(shows("Launcher"), 2))


def main():
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    user = Path(os.environ["XDG_CONFIG_HOME"]) / "athanor" / "bar" / "layout.toml"

    if not check("READY=1 on NOTIFY_SOCKET", wait_for(READY_FILE.exists, 10)):
        return 1
    pid = int(PID_FILE.read_text(encoding="utf-8"))
    app = find_application(Atspi, "athanor-dock")
    if not check("the dock is on the accessibility bus", app is not None):
        return 1

    def shows(name):
        return lambda: bool(buttons(app, Atspi, name))

    def gone(name):
        return lambda: not buttons(app, Atspi, name)

    def apply(text):
        user.write_text(text, encoding="utf-8")

    for opener in ("Launcher", "Workspaces", "Applications"):
        check(f"float: {opener} shows", wait_for(shows(opener), 5))
    check(
        "the test window is a running application",
        wait_for(shows(RUNNING_WINDOW_BUTTON), 5),
    )
    pss = pss_kb(pid)
    print(f"athanor-dock PSS (float, window shown): {pss} kB")

    # A second start of the same app asks the first for another window: with two, a press
    # opens the button's menu (BR7).
    subprocess.Popen(["python3", WINDOW, "1"])
    check(
        "a second window groups under the same button",
        wait_for(shows(RUNNING_WINDOWS_BUTTON), 5),
    )
    pin = menu_row_after(app, Atspi, RUNNING_WINDOWS_BUTTON, "Pin to Dock")
    if check("the menu offers Pin to Dock", pin is not None):
        pin.do_action(0)
    check(
        "Pin to Dock writes the id to the favourites file",
        wait_for(lambda: PINNED_ID in favorites_text(), 3),
        repr(favorites_text()),
    )
    unpin = menu_row_after(app, Atspi, RUNNING_WINDOWS_BUTTON, "Unpin from Dock")
    check(
        "the pinned app's menu offers Unpin from Dock, not Pin to Dock",
        unpin is not None and not buttons(app, Atspi, "Pin to Dock"),
    )
    if unpin is not None:
        unpin.do_action(0)
    check(
        "Unpin from Dock removes the id from the favourites file",
        wait_for(
            lambda: (
                favorites_text().startswith("schema = 1")
                and PINNED_ID not in favorites_text()
            ),
            3,
        ),
        repr(favorites_text()),
    )

    # Another writer (the bar under its preset, a sync tool) pins the app.
    favorites_file().write_text(
        f'schema = 1\nfavorites = ["{PINNED_ID}"]\n', encoding="utf-8"
    )
    unpin = None
    if wait_for(lambda: PINNED_ID in favorites_text(), 1):
        unpin = menu_row_after(app, Atspi, RUNNING_WINDOWS_BUTTON, "Unpin from Dock")
    check("a pin another writer made is followed live", unpin is not None)
    if unpin is not None:
        unpin.do_action(0)
    check(
        "and unpinning it leaves the file with no favourite",
        wait_for(lambda: PINNED_ID not in favorites_text(), 3),
        repr(favorites_text()),
    )

    apply(layout("float", "top", "auto-hide"))
    if os.environ.get("ATHANOR_DOCK_TOOLKIT") == "1":
        intellihide(app, Atspi, apply, shows, gone)
    else:
        check(
            "auto-hide: the island leaves for the strip within 2 s",
            wait_for(gone("Launcher"), 2),
        )
    if under_athanor() and os.environ.get("ATHANOR_DOCK_TOOLKIT") != "1":
        # The dock's strip is the one on-demand surface of the top layer here (AX7, #828), so
        # the cycle's first step reaches it and its second goes back to the window.
        cycle()
        check(
            "auto-hide: the keyboard on the strip shows the island",
            wait_for(shows("Launcher"), 2),
        )
        cycle()
        check(
            "auto-hide: the keyboard leaving takes the island away",
            wait_for(gone("Launcher"), 2),
        )
    apply(layout("float", "top", "visible"))
    check("visible: the island shows again", wait_for(shows("Launcher"), 2))
    apply(layout("float", "top", "none"))
    check("none: no dock surface", wait_for(gone("Launcher"), 2))
    apply(layout("float", "top", "visible"))
    wait_for(shows("Launcher"), 2)
    apply(layout("bar", "bottom", None))
    check("the bar preset: no dock surface", wait_for(gone("Launcher"), 2))
    apply(layout("float", "bottom", "visible"))
    check(
        "a bottom panel: the dock comes back",
        wait_for(shows("Launcher"), 2),
    )
    vertical, detail = upright(app, Atspi)
    check("a bottom panel: the dock stands vertically, on a side edge", vertical, detail)
    apply(layout("float", "top", "none"))
    wait_for(gone("Launcher"), 2)
    apply(BROKEN)
    check(
        "a broken document falls back to the vendor float, dock included",
        wait_for(shows("Launcher"), 2),
    )
    check(
        "the broken document is left as it was",
        user.read_text(encoding="utf-8") == BROKEN,
    )
    check("the dock survives every change", alive(pid))

    check(
        "PSS at rest within 48 MB (item 17)",
        pss is not None and pss <= PSS_LIMIT_KB,
        f"{pss} kB",
    )
    if failures:
        print(f"dock-e2e: {len(failures)} failed", file=sys.stderr)
        return 1
    print("dock-e2e: every check passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
