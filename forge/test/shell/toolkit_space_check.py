#!/usr/bin/python3
"""toolkit_space_check.py - Sal's Space from the keyboard, through wtype's virtual keyboard, read
on the accessibility bus (#1578). Run as RIG_HOLD beside athanor-sal-gallery on its choices
page, in English:

- Space held down on the check "Option one" for longer than the key's repeat delay leaves it
  checked; its release unchecks it, with one change of the state and no more;
- Space pressed and released on the shortcut capture starts its recording, which raises no
  event of its own: its prompt is announced all the same, so the window took the activation;
- Space on the page toggle "Menus" shows its page, and Space on its button "Open a menu" opens
  the menu, which stays open: the popup's grab names the serial of Space's release, which a
  compositor that refuses it answers by dismissing the popup at once.

The focus moves through AT-SPI (`grab_focus`); only the keys come from the keyboard.
"""

import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from atspi_check import children, find_application
from orca_walk import wtype

APP = "athanor-sal-gallery"
CHECK = ("check box", "Option one")
CAPTURE = ("button", "Open a terminal: Super+T")
PROMPT = "Press the new shortcut"
PAGE = ("toggle button", "Menus")
# AccessKit names AT-SPI's push button "button".
MENU_BUTTON = ("button", "Open a menu")
MENU_ITEM = ("menu item", "New window")
# Longer than any key repeat delay the compositor sets, so that a repeat would show.
HOLD_MS = 1500
TIMEOUT = 10


def pump(GLib, seconds, done):
    """Dispatches the bus's events until `done()` holds, or `seconds` pass; whether it held."""
    context = GLib.MainContext.default()
    deadline = time.monotonic() + seconds
    while True:
        while context.iteration(False):
            pass
        if done():
            return True
        if time.monotonic() > deadline:
            return False
        time.sleep(0.05)


def descendant(node, role, name):
    for child in children(node):
        if child.get_role_name() == role and child.get_name() == name:
            return child
        if (found := descendant(child, role, name)) is not None:
            return found
    return None


def focus(Atspi, GLib, node):
    """Gives `node` the focus through AT-SPI; whether it took it."""
    node.get_component_iface().grab_focus()
    return pump(
        GLib, TIMEOUT, lambda: node.get_state_set().contains(Atspi.StateType.FOCUSED)
    )


def space():
    """Presses and releases Space; whether wtype succeeded."""
    return subprocess.run([*wtype(), "-k", "space"], check=False).returncode == 0


def menu_on_space(Atspi, GLib, app):
    """Space shows the menus page from its toggle and opens the menu from its button, which stays
    open; the failures."""
    showing = Atspi.StateType.SHOWING

    def shown(role_name):
        node = descendant(app, *role_name)
        return node if node is not None and node.get_state_set().contains(showing) else None

    page = descendant(app, *PAGE)
    if page is None or not focus(Atspi, GLib, page):
        return [f"{PAGE} missing or did not take the focus"]
    if not space():
        return ["wtype failed on Space"]
    if not pump(GLib, TIMEOUT, lambda: shown(MENU_BUTTON) is not None):
        return [f"Space on {PAGE} did not show {MENU_BUTTON}"]
    if not focus(Atspi, GLib, shown(MENU_BUTTON)):
        return [f"{MENU_BUTTON} did not take the focus"]
    if not space():
        return ["wtype failed on Space"]
    failures = []
    if not pump(GLib, TIMEOUT, lambda: shown(MENU_ITEM) is not None):
        failures.append(f"Space on {MENU_BUTTON} opened no menu with {MENU_ITEM}")
    else:
        # A popup whose grab the compositor refuses is dismissed at once.
        pump(GLib, 1, lambda: False)
        if shown(MENU_ITEM) is None:
            failures.append(f"the menu Space opened from {MENU_BUTTON} closed by itself")
    if subprocess.run([*wtype(), "-k", "Escape"], check=False).returncode != 0:
        failures.append("wtype failed on Escape")
    return failures


def main():
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    app = find_application(Atspi, APP)
    if app is None:
        print(f"FAIL no application {APP} on the accessibility bus", file=sys.stderr)
        return 1
    def lookup():
        return descendant(app, *CHECK), descendant(app, *CAPTURE)

    pump(GLib, TIMEOUT, lambda: None not in lookup())
    check, capture = lookup()
    if check is None or capture is None:
        print(f"FAIL no {CHECK} or {CAPTURE} in {APP}", file=sys.stderr)
        return 1
    failures = []
    checked = Atspi.StateType.CHECKED

    changes = []
    states = Atspi.EventListener.new(
        lambda event: changes.append(event.detail1) if event.source == check else None
    )
    states.register("object:state-changed:checked")
    if not check.get_state_set().contains(checked):
        failures.append(f"{CHECK} starts unchecked; the page starts it checked")
    elif not focus(Atspi, GLib, check):
        failures.append(f"{CHECK} did not take the focus")
    else:
        held = subprocess.Popen(
            [*wtype(), "-P", "space", "-s", str(HOLD_MS), "-p", "space"]
        )
        pump(GLib, HOLD_MS / 2000, lambda: False)
        if not check.get_state_set().contains(checked) or changes:
            failures.append(f"{CHECK} changed while Space was held: {changes}")
        if held.wait(timeout=TIMEOUT) != 0:
            failures.append(f"wtype failed: exit {held.returncode}")
        pump(GLib, TIMEOUT, lambda: not check.get_state_set().contains(checked))
        # A second change would come at once: the release is one key event.
        pump(GLib, 1, lambda: False)
        if check.get_state_set().contains(checked) or changes != [0]:
            failures.append(
                f"{CHECK} after the release: changes {changes}, expected [0]"
            )

    heard = []
    announcements = Atspi.EventListener.new(lambda event: heard.append(event.any_data))
    announcements.register("object:announcement")
    if not focus(Atspi, GLib, capture):
        failures.append(f"{CAPTURE} did not take the focus")
    elif subprocess.run([*wtype(), "-k", "space"], check=False).returncode != 0:
        failures.append("wtype failed on Space")
    elif not pump(GLib, TIMEOUT, lambda: PROMPT in heard):
        failures.append(f"Space on {CAPTURE} announced {heard}, expected {PROMPT!r}")
    # The capture records the next key: Escape stops it and keeps the shortcut it had.
    if subprocess.run([*wtype(), "-k", "Escape"], check=False).returncode != 0:
        failures.append("wtype failed on Escape")

    failures += menu_on_space(Atspi, GLib, app)

    for line in failures:
        print(f"FAIL {line}", file=sys.stderr)
    print(f"check changes {changes}; heard {heard}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
