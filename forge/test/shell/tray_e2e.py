#!/usr/bin/python3
"""tray_e2e.py - package 2b.3's tray in a scene (doc_bar.md BR5, BR9, items 9, 11, 17): the bar
as the host of the real athanor-shelld's watcher, with tray_item.py's two items, and the
menu of the first open from the start (ATHANOR_BAR_OPEN=tray). Also checks the List of
notifications (SH1): the bar runs as athanor-bar.service and fake_systemd.py answers for the
unit as systemd would, so athanor-shelld serves the List and the button shows. Runs as
scene.sh's RIG_HOLD, with bar_session.py --unit --tray --respawn as the client. Prints one line per
check and exits 1 if any fails.

The menu is then opened from the keyboard, and the item changes its words while it is open: the
focus never goes to an entry that is not certainly the same, and Enter runs none.
"""

import os
import re
import signal
import subprocess
import sys
from pathlib import Path

from gi.repository import Gio, GLib

sys.path.insert(0, str(Path(__file__).resolve().parent))
from atspi_check import afresh, collect, find_application, problems, walk  # noqa: E402
from bar_e2e import (  # noqa: E402
    PID_FILE,
    PSS_LIMIT_KB,
    READY_FILE,
    alive,
    buttons,
    buttons_matching,
    check,
    failures,
    press,
    pss_kb,
    wait_for,
)
from orca_walk import cycle, wtype  # noqa: E402
from toolkit_space_check import focus, pump  # noqa: E402

SHELLD_PID_FILE = Path("/tmp/athanor-shelld.pid")
WATCHER = "org.kde.StatusNotifierWatcher"
MENU_ROLES = {"menu item", "check menu item", "radio menu item"}


def menu_items(app, Atspi):
    """{name: accessible} of the showing menu rows."""
    def read():
        rows = collect(
            app,
            lambda node: node.get_role_name() in MENU_ROLES
            and node.get_state_set().contains(Atspi.StateType.SHOWING),
        )
        return {row.get_name(): row for row in rows}

    return afresh(read)


def has_state(accessible, Atspi, state):
    return accessible.get_state_set().contains(state)


def host_registered():
    session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    try:
        (value,) = session.call_sync(
            WATCHER,
            "/StatusNotifierWatcher",
            "org.freedesktop.DBus.Properties",
            "Get",
            GLib.Variant("(ss)", (WATCHER, "IsStatusNotifierHostRegistered")),
            GLib.VariantType("(v)"),
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        ).unpack()
    except GLib.Error:
        return False
    return bool(value)


def changing_menu(app, Atspi, log):
    """The item's menu, opened from the keyboard, whose entries change their words under the
    focus. What a screen reader is told is what the bus says of the focus."""
    state = Atspi.StateType.FOCUSED
    told = []

    def hear(event):
        if event.detail1 and event.source.get_role_name() in MENU_ROLES:
            told.append(event.source.get_name())

    def focused():
        rows = menu_items(app, Atspi)
        return [name for name, row in rows.items() if has_state(row, Atspi, state)]

    def settle():
        pump(GLib, 1, lambda: False)

    def key(name):
        subprocess.run([*wtype(), "-k", name], check=True)
        settle()

    def clicks():
        lines = log.read_text(encoding="utf-8").splitlines()
        return [line for line in lines if line.endswith(" clicked")]

    def layouts():
        return log.read_text(encoding="utf-8").count("GetLayout ")

    def change(step, shows):
        told.clear()
        before = layouts()
        Gio.bus_get_sync(Gio.BusType.SESSION, None).call_sync(
            "org.athanor.TestItem",
            "/StatusNotifierItem",
            "org.kde.StatusNotifierItem",
            "SecondaryActivate",
            GLib.Variant("(ii)", (step, 0)),
            None,
            Gio.DBusCallFlags.NONE,
            2000,
            None,
        )
        check(
            f"the open menu is read again and says {shows}",
            pump(GLib, 5, lambda: layouts() > before and shows in menu_items(app, Atspi)),
            repr(sorted(menu_items(app, Atspi))),
        )
        settle()

    def nowhere(when):
        check(f"no entry has the focus {when}", focused() == [], repr(focused()))
        check(f"and a screen reader is told of none {when}", told == [], repr(told))
        before = clicks()
        key("Return")
        check(f"Enter runs no entry {when}", clicks() == before, repr(clicks()))

    listener = Atspi.EventListener.new(hear)
    listener.register("object:state-changed:focused")
    # The test window holds the keyboard until Ctrl+Alt+Tab.
    cycle()
    item = buttons(app, Atspi, "Test item")
    check("the item takes the focus", bool(item) and focus(Atspi, GLib, item[0]))
    key("Menu")
    check("the Menu key opens its menu on the first entry", focused() == ["Open window"], repr(focused()))
    check("and a screen reader is told of it", "Open window" in told, repr(told))
    change(1, "Delete all")
    nowhere("once two entries changed")
    change(2, "Erase all")
    nowhere("once they changed again")
    key("Down")
    check("an arrow enters the menu again", len(focused()) == 1, repr(focused()))

    for _ in range(12):
        if focused() == ["More"]:
            break
        key("Down")
    key("Return")
    key("Down")
    check("the submenu is open, on its entry", focused() == ["About"], repr(focused()))
    change(1, "About")
    check("the entry that is the same keeps the focus", focused() == ["About"], repr(focused()))
    # A menu drawn again has new accessible nodes, so the entry is told once more.
    check("and a screen reader is told of no other", set(told) <= {"About"}, repr(told))
    change(3, "Reset")
    nowhere("once the submenu's entry changed too")
    check("the submenu is still open", "Reset" in menu_items(app, Atspi))
    key("Down")
    check("an arrow enters the submenu again", len(focused()) == 1, repr(focused()))
    for _ in range(2):
        key("Escape")
    listener.deregister("object:state-changed:focused")
    check("Escape closes the menu", not menu_items(app, Atspi), repr(sorted(menu_items(app, Atspi))))


def main():
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    log = Path("/out") / f"{os.environ['RIG_TAG']}-tray.log"
    client_log = Path("/out") / f"{os.environ['RIG_TAG']}-client.log"

    def logged(line):
        return lambda: line in log.read_text(encoding="utf-8").splitlines()

    if not check("READY=1 on NOTIFY_SOCKET", wait_for(READY_FILE.exists, 10)):
        return 1
    pid = int(PID_FILE.read_text(encoding="utf-8"))
    app = find_application(Atspi, "athanor-bar")
    if not check("the bar is on the accessibility bus", app is not None):
        return 1

    check("the active item shows (BR5)", wait_for(lambda: buttons(app, Atspi, "Test item"), 5))
    check("a Passive item does not show", not buttons(app, Atspi, "Passive item"))
    check("the bar registered as the host", wait_for(host_registered, 3))

    items = {}

    def menu_open():
        items.clear()
        items.update(menu_items(app, Atspi))
        return "Open window" in items

    check("the menu is open from the start", wait_for(menu_open, 5), repr(sorted(items)))
    check(
        "the mnemonic underscore is not shown and the invisible entry is left out",
        "Hidden" not in items and not any("_" in name for name in items),
        repr(sorted(items)),
    )
    check("the submenu entry shows", "More" in items)
    if {"Mute", "Low quality", "High quality", "Sync now"} <= items.keys():
        check("a checked check item is checked", has_state(items["Mute"], Atspi, Atspi.StateType.CHECKED))
        check(
            "the active radio item is checked",
            has_state(items["High quality"], Atspi, Atspi.StateType.CHECKED),
        )
        check(
            "the other radio item is not",
            not has_state(items["Low quality"], Atspi, Atspi.StateType.CHECKED),
        )
        check(
            "a disabled item is not sensitive",
            not has_state(items["Sync now"], Atspi, Atspi.StateType.SENSITIVE),
        )
    else:
        check("every menu entry shows", False, repr(sorted(items)))
    check("the host asked before showing", logged("AboutToShow 0")())
    check("the host fetched the whole layout", logged("GetLayout 0 -1")())
    check("the host said the menu opened", wait_for(logged("Event 0 opened"), 3))
    nodes = [(role, name, shown) for role, name, shown, _ in walk(app, Atspi)]
    check(
        "every interactive widget of the open menu has a name (BR9)",
        not problems(nodes, 8),
        repr(problems(nodes, 8)),
    )

    if "Open window" in items:
        items["Open window"].do_action(0)
    check("activating an entry sends Event clicked", wait_for(logged("Event 1 clicked"), 3))
    check("the menu closes after an entry", wait_for(lambda: not menu_open(), 3))
    check("closing the menu sends Event closed", wait_for(logged("Event 0 closed"), 3))

    check("a click on the item", press(app, Atspi, "Test item"))
    check("activates it", wait_for(logged("Activate 0 0"), 3))
    changing_menu(app, Atspi, log)

    # The bar runs as athanor-bar.service and fake_systemd.py answers for the unit, as
    # systemd would: athanor-shelld serves the List.
    check(
        "athanor-shelld served the bar's List in athanor-bar.service",
        "listed 0 notifications from athanor-shelld"
        in client_log.read_text(encoding="utf-8"),
    )
    check(
        "a served List shows the notification button (SH1)",
        wait_for(
            lambda: bool(
                buttons_matching(app, Atspi, re.compile(r"^Notifications"))
            ),
            3,
        ),
    )

    old = int(SHELLD_PID_FILE.read_text(encoding="utf-8"))
    os.kill(old, signal.SIGKILL)
    check(
        "athanor-shelld is started again (item 9)",
        wait_for(lambda: int(SHELLD_PID_FILE.read_text(encoding="utf-8")) != old, 5),
    )
    check("the bar registers as the host again", wait_for(host_registered, 10))
    check(
        "the item shows again once it registered anew",
        wait_for(lambda: buttons(app, Atspi, "Test item"), 10),
    )
    check("although it refused its first read", logged("GetAll refused")())
    check("the bar outlives the watcher", alive(pid))

    text = client_log.read_text(encoding="utf-8")
    check("no panic in the bar's log", "panicked" not in text)
    pss = pss_kb(pid)
    print(f"athanor-bar PSS with the tray: {pss} kB")
    check("PSS within 64 MB (item 17)", pss is not None and pss <= PSS_LIMIT_KB, f"{pss} kB")
    if failures:
        print(f"tray-e2e: {len(failures)} failed", file=sys.stderr)
        for role, name, _, depth in walk(app, Atspi):
            print(f"{'  ' * depth}{role}: {name!r}", file=sys.stderr)
        return 1
    print("tray-e2e: every check passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
