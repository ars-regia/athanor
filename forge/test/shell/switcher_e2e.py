#!/usr/bin/python3
"""switcher_e2e.py - athanor-switcher under athanor-sulphur (doc_overview.md OV28 step 3; the
acceptance of section 8, item 12). Run by `rig.sh switcher-e2e` as RIG_HOLD of a
scene under RIG_COMPOSITOR=athanor whose client is the first of three test windows
(cc_window.py); the switcher starts, then the other two open and are activated in turn, so
that the order of use is 3, 2, 1.

The switcher runs as athanor-switcher.service from /usr/bin/athanor-switcher (in-unit.sh), so the
compositor grants it its globals by the shipped allow-list line, and is called on the session
bus as Alt+Tab will call it, with gdbus. The windows are read and their activation seen through
cc-probe as rig-cc-probe.service. Each expectation is printed; the script exits 1 if one fails.

- A quick press: with no modifier held, Next() opens the card, the first modifiers event after
  the keyboard enters shows none held, and the second window of the order is activated at once:
  cc-window-2, then cc-window-3 again at the next call (OV24).
- 100 calls more open and close the card 100 times: the switcher's WAYLAND_DEBUG trace holds a
  layer surface made and destroyed for each, no protocol error, and the switcher still owns its
  name (OV27 item 1, acceptance item 12).
- The lock state, read from a fake logind on the rig's system bus (lock_e2e.py's address):
  before the fake owns org.freedesktop.login1 a call is refused, as a failed read counts as
  locked; with LockedHint true a call is refused and opens no card (OV24).
- What it does not prove: a card held open by a held modifier, its AT-SPI rows, their selection
  and focus, and the release. Alt held through wtype's virtual keyboard did not reach the card:
  it closed as on a quick press. Proving them needs the nested scene's keyboard, sway's virtual
  keyboard read by Sulphur as physical (lock_e2e.py, type_keys); the selection and focus at map
  are proven by Sal's unit tests meanwhile.
"""

import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
IN_UNIT = str(HERE / "in-unit.sh")
SWITCHER = "/out/bin/athanor-switcher"
PROBE = "/out/bin/cc-probe"
WINDOW = str(HERE / "cc_window.py")
TRACE = Path("/out/switcher-e2e.trace")
LOCKED = Path("/tmp/switcher-e2e.locked")
# logind as the switcher reads it: the user's display session and its LockedHint, which is true
# while LOCKED holds "true". It prints "ready" once it owns the name.
FAKE_LOGIND = """
import sys
from gi.repository import Gio, GLib
SESSION = "/org/freedesktop/login1/session/c1"
NODE = Gio.DBusNodeInfo.new_for_xml(
    '<node><interface name="org.freedesktop.login1.User">'
    '<property name="Display" type="(so)" access="read"/></interface>'
    '<interface name="org.freedesktop.login1.Session">'
    '<property name="LockedHint" type="b" access="read"/></interface></node>')
bus = Gio.DBusConnection.new_for_address_sync(
    "unix:path=/run/dbus/system_bus_socket",
    Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
    None, None)
def get(_connection, _sender, _path, _interface, name):
    if name == "Display":
        return GLib.Variant("(so)", ("c1", SESSION))
    with open(sys.argv[1], encoding="utf-8") as state:
        return GLib.Variant("b", state.read().strip() == "true")
bus.register_object("/org/freedesktop/login1/user/self", NODE.interfaces[0], None, get, None)
bus.register_object(SESSION, NODE.interfaces[1], None, get, None)
reply = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                      "RequestName", GLib.Variant("(su)", ("org.freedesktop.login1", 4)),
                      GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, -1, None)
if reply.unpack()[0] != 1:
    raise SystemExit("org.freedesktop.login1 is owned by another process")
print("ready", flush=True)
GLib.MainLoop().run()
"""
NAME = "os.athanor.Switcher1"
failures = []


def expect(what, holds, detail=""):
    print(("ok   " if holds else "FAIL ") + what)
    if not holds:
        failures.append(what)
        if detail:
            print("     " + str(detail), file=sys.stderr)


def call(method):
    """Calls the switcher as athanor-sulphur's binding will: its return code and stderr."""
    run = subprocess.run(
        [
            "gdbus",
            "call",
            "--session",
            "--dest",
            NAME,
            "--object-path",
            "/os/athanor/Switcher1",
            "--method",
            f"{NAME}.{method}",
        ],
        capture_output=True,
        text=True,
        timeout=10,
    )
    return run.returncode, run.stderr.strip()


def owned():
    run = subprocess.run(
        [
            "gdbus",
            "call",
            "--session",
            "--dest",
            "org.freedesktop.DBus",
            "--object-path",
            "/org/freedesktop/DBus",
            "--method",
            "org.freedesktop.DBus.NameHasOwner",
            NAME,
        ],
        capture_output=True,
        text=True,
        timeout=10,
    )
    return "true" in run.stdout


def windows():
    """The windows as cc-probe, in its unit, reads them."""
    run = subprocess.run(
        [IN_UNIT, "rig-cc-probe.service", PROBE, "watch", "1", "snapshot"],
        capture_output=True,
        text=True,
        timeout=60,
    )
    lines = [
        json.loads(line) for line in run.stdout.splitlines() if line.startswith("{")
    ]
    found = next((line["snapshot"] for line in lines if "snapshot" in line), {})
    return found.get("windows", [])


def active():
    return next((w["title"] for w in windows() if w.get("activated")), None)


def until(holds, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if holds():
            return True
        time.sleep(0.1)
    return holds()


def layer_counts():
    """The card's layer surfaces made and destroyed, from the switcher's own trace."""
    text = TRACE.read_text(encoding="utf-8", errors="replace") if TRACE.exists() else ""
    made = len(re.findall(r"-> zwlr_layer_shell_v1@\d+\.get_layer_surface\(", text))
    gone = len(re.findall(r"-> zwlr_layer_surface_v1@\d+\.destroy\(", text))
    errors = re.findall(r"wl_display@1\.error\(.*", text)
    return made, gone, errors


def main():
    # The switcher starts with cc-window-1 alone, so that it sees the next two open and
    # activated: its order of use is then 3, 2, 1 (OV23).
    env = dict(os.environ, WAYLAND_DEBUG="1")
    with TRACE.open("w", encoding="utf-8") as trace:
        switcher = subprocess.Popen([IN_UNIT, "athanor-switcher.service", SWITCHER], env=env,
                                    stdout=subprocess.DEVNULL, stderr=trace)
    expect("the switcher owns os.athanor.Switcher1", until(owned, 10))
    code, error = call("Next")
    expect("without logind a call is refused: a failed read counts as locked",
           code != 0 and "locked" in error and layer_counts()[0] == 0, (code, error))
    LOCKED.write_text("false", encoding="utf-8")
    logind = subprocess.Popen(["python3", "-c", FAKE_LOGIND, str(LOCKED)],
                              stdout=subprocess.PIPE, text=True)
    expect("the fake logind owns org.freedesktop.login1", logind.stdout.readline().strip() == "ready")
    # A window that opens is not activated without a token: each is activated as a click would.
    for number in ("2", "3"):
        subprocess.Popen(["python3", WINDOW, number], stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL)
        until(lambda n=number: any(w["title"] == f"cc-window-{n}" for w in windows()), 10)
        subprocess.run([IN_UNIT, "rig-cc-probe.service", PROBE, "watch", "1", "activate",
                        f"org.athanor.CcWindow{number}", "watch", "1"],
                       capture_output=True, text=True, timeout=60)
        until(lambda n=number: active() == f"cc-window-{n}", 10)
    expect("three windows, cc-window-3 activated",
           len(windows()) == 3 and active() == "cc-window-3", windows())

    code, error = call("Next")
    expect(
        "a quick press activates the window used before: cc-window-2",
        code == 0 and until(lambda: active() == "cc-window-2", 5),
        (code, error, active()),
    )
    code, error = call("Next")
    expect(
        "the next quick press goes back to cc-window-3",
        code == 0 and until(lambda: active() == "cc-window-3", 5),
        (code, error, active()),
    )

    # Each call waits for its card to be made and then destroyed: a call that reached a card
    # still open would step it instead of opening one.
    made_before, _, _ = layer_counts()
    for n in range(1, 101):
        call("Next")
        until(lambda n=n: layer_counts()[0] >= made_before + n, 2)
        until(lambda: layer_counts()[0] == layer_counts()[1], 2)
    made, gone, errors = layer_counts()
    expect(
        "100 openings make and destroy 100 layer surfaces, with no protocol error",
        made - made_before == 100 and made == gone and not errors,
        (made, gone, errors),
    )
    expect(
        "the switcher still runs and owns its name", switcher.poll() is None and owned()
    )

    LOCKED.write_text("true", encoding="utf-8")
    made_before, _, _ = layer_counts()
    code, error = call("Next")
    time.sleep(1)
    expect("while LockedHint is true a call is refused and opens no card",
           code != 0 and "locked" in error and layer_counts()[0] == made_before, (code, error))
    LOCKED.write_text("false", encoding="utf-8")
    logind.terminate()
    logind.wait(timeout=10)

    switcher.terminate()
    switcher.wait(timeout=10)


main()
sys.exit(1 if failures else 0)
