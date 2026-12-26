#!/usr/bin/python3
"""toolkit_refill_check.py - what Sal keeps of a view drawn again while it is used, through
wtype's virtual keyboard, read on the accessibility bus. Run as RIG_HOLD beside
`athanor-sal-gallery --refill`, in English: a list of items whose buttons all have the same two
names.

- Enter on "Connect" of the third item moves the item to the top, in a new `Ui`: the focus is
  still on "Connect" of that item, which is still the same object on the bus, with no change of
  the focus on the way;
- Enter there again moves the item to the end, in a `Ui` put in place of the other as it is, with
  the focus set by the application: the same object still, and no change of the focus;
- Enter on "Forget" of the second item removes it, by filling the list again: no control has the
  focus, Enter then acts on nothing, and Tab goes to the item that followed.
"""

import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from atspi_check import children, find_application
from orca_walk import wtype
from toolkit_space_check import TIMEOUT, focus, pump

APP = "athanor-sal-gallery"
ITEMS = ["Alpha", "Beta", "Gamma", "Delta"]
MOVED = ["Gamma", "Alpha", "Beta", "Delta"]
SWAPPED = ["Alpha", "Beta", "Delta", "Gamma"]
LEFT = ["Beta", "Delta", "Gamma"]


def controls(node, item=None):
    """Each button under `node` with the item it is in: the name of the label before it."""
    found = []
    stack = [node]
    while stack:
        node = stack.pop()
        if node.get_role_name() == "label" and node.get_name() in ITEMS:
            item = node.get_name()
        elif node.get_role_name() == "button" and item is not None:
            found.append((item, node.get_name(), node))
        stack.extend(reversed(list(children(node))))
    return found


def main():
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    app = find_application(Atspi, APP)
    if app is None:
        print(f"FAIL no application {APP} on the accessibility bus", file=sys.stderr)
        return 1

    def order():
        return [item for item, name, _ in controls(app) if name == "Connect"]

    def button(item, name):
        return next(node for i, n, node in controls(app) if (i, n) == (item, name))

    def focused():
        state = Atspi.StateType.FOCUSED
        return [
            (i, n)
            for i, n, node in controls(app)
            if node.get_state_set().contains(state)
        ]

    def key(name):
        subprocess.run([*wtype(), "-k", name], check=True)

    if not pump(GLib, TIMEOUT, lambda: order() == ITEMS):
        print(f"FAIL the items are {order()}, not {ITEMS}", file=sys.stderr)
        return 1
    failures = []
    moves = []
    states = Atspi.EventListener.new(
        lambda event: moves.append(event.source.get_name())
    )

    connect = button("Gamma", "Connect")
    if not focus(Atspi, GLib, connect):
        failures.append("Connect of Gamma did not take the focus")
    pump(GLib, 1, lambda: False)
    states.register("object:state-changed:focused")
    for items in (MOVED, SWAPPED):
        key("Return")
        if not pump(GLib, TIMEOUT, lambda: order() == items):
            failures.append(f"Enter on Connect of Gamma left {order()}, not {items}")
        # What came with the new widgets has come.
        pump(GLib, 1, lambda: False)
        if focused() != [("Gamma", "Connect")]:
            failures.append(f"the focus is on {focused()} with the items {items}")
        if button("Gamma", "Connect") != connect:
            failures.append(
                f"Connect of Gamma is another object with the items {items}"
            )
        if moves:
            failures.append(f"the focus changed on the way to {items}: {moves}")
        moves.clear()

    if not focus(Atspi, GLib, button("Alpha", "Forget")):
        failures.append("Forget of Alpha did not take the focus")
    key("Return")
    if not pump(GLib, TIMEOUT, lambda: order() == LEFT):
        failures.append(f"Enter on Forget of Alpha left {order()}, expected {LEFT}")
    pump(GLib, 1, lambda: False)
    if focused():
        failures.append(f"the focus went to {focused()} as Alpha went")
    key("Return")
    pump(GLib, 1, lambda: False)
    if order() != LEFT:
        failures.append(f"Enter with no focus changed the items to {order()}")
    key("Tab")
    if not pump(GLib, TIMEOUT, lambda: focused() == [("Beta", "Connect")]):
        failures.append(f"Tab went to {focused()}, expected Connect of Beta")

    for line in failures:
        print(f"FAIL {line}", file=sys.stderr)
    print(f"items {order()}; focus {focused()}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
