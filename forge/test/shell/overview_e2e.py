#!/usr/bin/python3
"""overview_e2e.py - athanor-overview under athanor-sulphur (doc_overview.md OV19 steps 1 to 4
under section 9; #1587). Run by `rig.sh overview-e2e` as RIG_HOLD of a scene
whose client is one test window (cc_window.py).

The overview runs as athanor-overview.service from /usr/bin/athanor-overview (in-unit.sh), so the
compositor grants it its globals by the shipped allow-list line, and is called on the session bus
with gdbus. Each expectation is printed; the script exits 1 if one fails.

- With enable-animations off before it starts, Hide draws no animation (VL9).
- It owns os.athanor.Overview1, and its WAYLAND_DEBUG trace binds athanor_workspace_manager_v1
  with no protocol error (OV3, OV32).
- Before a fake logind owns org.freedesktop.login1 every call is AccessDenied: a failed read of
  the lock state counts as locked. With LockedHint false Show, Hide, ShowApplication and Toggle are
  answered, and its trace opens the overview's layer surfaces and the hot corner's (OV4, OV14);
  a malformed app id is InvalidArgs (D5). With LockedHint true every call is AccessDenied, and the refusal is logged
  at info (OV10, D4).
- The overview's system bus is a Relay (switcher_e2e.py): once it cut the connections the lock
  state is read and watched on, the bus still up, a call is answered again, and the overview
  shown then hides when the session locks.
- A second athanor-overview exits non-zero, since the name is taken, and the first keeps it.
- No libvulkan is mapped into the process (OV30, acceptance item 9).
- SIGTERM ends it with status 0.
- Run again as rig-overview-ungranted.service, a unit with no line of the allow-list, it keeps
  its name, answers every call Failed naming the globals it lacks, and ends with status 0.
- The session bus away for 30 s (switcher_e2e.py, without_the_bus): the overview, granted and
  shown or ungranted, stays the same process, with no surface and next to no processor time, and
  ends once, with a failure, when the bus is back; SIGTERM meanwhile ends it with status 0
  within a second.
"""

import os
import re
import subprocess
import sys
import time
from pathlib import Path

from switcher_e2e import (Client, Relay, expect, failures, on, picture, until,
                          without_the_bus)

HERE = Path(__file__).resolve().parent
IN_UNIT = str(HERE / "in-unit.sh")
OVERVIEW = "/out/bin/athanor-overview"
TRACE = Path("/out/overview-e2e.trace")
UNGRANTED_TRACE = Path("/out/overview-e2e-ungranted.trace")
LOCKED = Path("/tmp/overview-e2e.locked")
NAME = "os.athanor.Overview1"
# logind as the overview reads it: the user's display session and its LockedHint, which is true
# while LOCKED holds "true", and signalled when it changes. It prints "ready" once it owns the
# name (switcher_e2e.py's).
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
def locked():
    with open(sys.argv[1], encoding="utf-8") as state:
        return state.read().strip() == "true"
def get(_connection, _sender, _path, _interface, name):
    if name == "Display":
        return GLib.Variant("(so)", ("c1", SESSION))
    return GLib.Variant("b", locked())
said = [locked()]
def tell():
    if (now := locked()) != said[0]:
        said[0] = now
        bus.emit_signal(None, SESSION, "org.freedesktop.DBus.Properties", "PropertiesChanged",
                        GLib.Variant("(sa{sv}as)", ("org.freedesktop.login1.Session",
                                                    {"LockedHint": GLib.Variant("b", now)}, [])))
    return True
GLib.timeout_add(100, tell)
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
BIND = re.compile(r'wl_registry@\d+\.bind\(\d+, Some\("athanor_workspace_manager_v1"\)')
CALLS = (("Show",), ("Hide",), ("ShowApplication", "'org.example.App'"), ("Toggle",))
# libwayland prints a new object as "new id zwlr_layer_surface_v1@21" and wayland-rs without
# "new id "; either may write "#" for "@".
SURFACE = re.compile(
    r'get_layer_surface\((?:new id )?zwlr_layer_surface_v1[@#](\d+), .*"athanor-overview"\)'
)
CORNER = re.compile(r'get_layer_surface\(.*"athanor-overview-corner"\)')


def call(method, *args, bus=None):
    """Calls the overview, on the session bus or on the one at `bus`: its return code and stderr,
    which names the D-Bus error."""
    run = subprocess.run(
        [
            "gdbus",
            "call",
            "--session",
            "--dest",
            NAME,
            "--object-path",
            "/os/athanor/Overview1",
            "--method",
            f"{NAME}.{method}",
            *args,
        ],
        env=on(bus),
        capture_output=True,
        text=True,
        timeout=10,
    )
    return run.returncode, run.stderr.strip()


def every_call_is(error, also=""):
    """Whether every method answers the D-Bus error `error`, its text holding `also`."""
    answers = [call(*c) for c in CALLS]
    held = all(
        code != 0 and f"org.freedesktop.DBus.Error.{error}" in text and also in text
        for code, text in answers
    )
    return held, answers


def owned(bus=None):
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
        env=on(bus),
        capture_output=True,
        text=True,
        timeout=10,
    )
    return "true" in run.stdout


def surface_requests(request):
    """How many times the trace sends `request` to the overview's own layer surface."""
    trace = text(TRACE)
    surface = SURFACE.search(trace)
    if not surface:
        return 0
    sent = rf"zwlr_layer_surface_v1[@#]{surface.group(1)}\.{re.escape(request)}"
    return len(re.findall(sent, trace))


def leaving_commits(before):
    """How many frames the overview's surface committed from the Hide that follows `before`
    characters of the trace to its move to the background layer; None until it moved."""
    trace = text(TRACE)
    layer = re.search(
        r'get_layer_surface\((?:new id )?zwlr_layer_surface_v1[@#](\d+), '
        r'wl_surface[@#](\d+), .*"athanor-overview"\)',
        trace,
    )
    after = trace[before:]
    hidden = re.search(rf"zwlr_layer_surface_v1[@#]{layer[1]}\.set_layer\(0\)", after)
    if not hidden:
        return None
    return len(re.findall(rf"wl_surface[@#]{layer[2]}\.commit\(", after[: hidden.start()]))


def text(path):
    return path.read_text(encoding="utf-8", errors="replace") if path.exists() else ""


def start(unit, trace, **env):
    env = dict(os.environ, WAYLAND_DEBUG="1", **env)
    with trace.open("w", encoding="utf-8") as out:
        return subprocess.Popen(
            [IN_UNIT, unit, OVERVIEW], env=env, stdout=subprocess.DEVNULL, stderr=out
        )


def stop(overview, what):
    overview.terminate()
    try:
        code = overview.wait(timeout=10)
    except subprocess.TimeoutExpired:
        overview.kill()
        code = overview.wait(timeout=10)
    expect(f"{what} ends with status 0 at SIGTERM", code == 0, code)
    # What the unit's ExecStopPost does after a clean stop: the run leaves the crash-loop record.
    record_exit()
    until(lambda: not owned(), 5)


def record_exit():
    subprocess.run(
        [OVERVIEW, "--record-exit"],
        env=dict(os.environ, SERVICE_RESULT="success"),
        check=False,
        timeout=10,
    )


def without_a_session_bus():
    def client(grant, ends=None):
        unit = f"{'athanor' if grant == 'granted' else 'rig-ungranted'}-overview.service"
        client = Client(
            f"the {grant} overview{' that is stopped' if ends else ''}", unit, OVERVIEW,
            Path(f"/out/overview-e2e-{grant}-{'stopped' if ends else 'waits'}.trace"), ends)
        bus = client.bus.address
        expect(f"{client.what} owns its name on a bus of its own", until(lambda: owned(bus), 15))
        # What the unit's ExecStopPost does: no start of this scene counts as a failure.
        record_exit()
        expect(f"{client.what} is {grant}", client.granted() == (grant == "granted"))
        if grant == "granted":
            client.plain = picture()
            code, error = call("Show", bus=bus)
            expect(f"{client.what} is shown",
                   code == 0 and until(lambda: "set_keyboard_interactivity(1)"
                                       in text(client.trace), 10)
                   and until(lambda: picture() != client.plain, 3), (code, error))
        return client

    without_the_bus([client("granted"), client("ungranted"), client("ungranted", 10)], 30, (0,))
    without_the_bus([client("granted", 10)], 10, (0,))


def main():
    subprocess.run(
        [
            "gsettings",
            "set",
            "org.gnome.desktop.interface",
            "enable-animations",
            "false",
        ],
        check=True,
        timeout=10,
    )
    system = Relay("/tmp/overview-e2e.system", "/run/dbus/system_bus_socket")
    overview = start(
        "athanor-overview.service", TRACE, DBUS_SYSTEM_BUS_ADDRESS=system.address
    )
    expect("the overview owns os.athanor.Overview1", until(owned, 15))
    bound = until(lambda: BIND.search(text(TRACE)), 10)
    trace = text(TRACE)
    expect(
        "its trace binds athanor_workspace_manager_v1 with no protocol error",
        bound and not re.search(r"wl_display@1\.error\(", trace),
        re.findall(r"wl_display@1\.error\(.*", trace),
    )
    held, answers = every_call_is("AccessDenied")
    expect(
        "without logind every call is refused: a failed read counts as locked",
        held,
        answers,
    )

    LOCKED.write_text("false", encoding="utf-8")
    logind = subprocess.Popen(
        ["python3", "-c", FAKE_LOGIND, str(LOCKED)], stdout=subprocess.PIPE, text=True
    )
    expect(
        "the fake logind owns org.freedesktop.login1",
        logind.stdout.readline().strip() == "ready",
    )
    surfaces = until(lambda: SURFACE.search(text(TRACE)) and CORNER.search(text(TRACE)), 10)
    expect(
        "its trace opens the overview's layer surface and the hot corner's",
        surfaces,
        text(TRACE)[-2000:],
    )
    # Only the shown state takes the keyboard; hidden and leaving give it back (OV4).
    for (method, *args), shown in zip(CALLS, (True, False, True, False)):
        keyboard = f"set_keyboard_interactivity({1 if shown else 0})"
        before = surface_requests(keyboard)
        mark = len(text(TRACE))
        code, error = call(method, *args)
        expect(f"unlocked, {method} is answered", code == 0, (code, error))
        expect(
            f"{method} {'shows' if shown else 'hides'} the overview's surface",
            until(lambda: surface_requests(keyboard) > before, 10),
            text(TRACE)[-2000:],
        )
        if method == "Hide":
            until(lambda: leaving_commits(mark) is not None, 10)
            frames = leaving_commits(mark)
            # One frame takes the keyboard away; an animation draws one per refresh.
            expect(
                "with animations off before it started, the overview leaves at once",
                frames is not None and frames <= 2,
                f"{frames} frames before the background layer",
            )
    before = surface_requests("set_keyboard_interactivity(1)")
    code, error = call("Hide")
    expect("Hide while hidden is answered", code == 0, (code, error))
    expect(
        "Hide while hidden does not show the overview",
        not until(lambda: surface_requests("set_keyboard_interactivity(1)") > before, 2),
        text(TRACE)[-2000:],
    )
    expect(
        "showing and hiding raise no protocol error",
        not re.search(r"wl_display@1\.error\(", text(TRACE)),
        re.findall(r"wl_display@1\.error\(.*", text(TRACE)),
    )
    code, error = call("ShowApplication", "'../org.example.App'")
    expect(
        "a malformed app id is InvalidArgs",
        code != 0 and "org.freedesktop.DBus.Error.InvalidArgs" in error,
        (code, error),
    )

    LOCKED.write_text("true", encoding="utf-8")
    held, answers = every_call_is("AccessDenied", "locked")
    expect("with LockedHint true every call is refused", held, answers)
    expect(
        "each refusal is logged at info",
        len(
            re.findall(r"(INFO|<6>).*the session is locked; the call is refused", text(TRACE))
        )
        >= 2 * len(CALLS),
        text(TRACE)[-2000:],
    )
    LOCKED.write_text("false", encoding="utf-8")

    cut = system.cut()
    expect("the lock state was read through the relay, which cut it", cut > 0, cut)
    before = surface_requests("set_keyboard_interactivity(1)")
    expect(
        "a call is answered again once those connections closed",
        until(lambda: call("Show")[0] == 0, 5)
        and until(lambda: surface_requests("set_keyboard_interactivity(1)") > before, 5),
        call("Show"),
    )
    # The watch waits a second before it is made again.
    time.sleep(3)
    before = surface_requests("set_keyboard_interactivity(0)")
    LOCKED.write_text("true", encoding="utf-8")
    expect(
        "the overview shown hides when the session locks after that",
        until(lambda: surface_requests("set_keyboard_interactivity(0)") > before, 5),
        text(TRACE)[-2000:],
    )
    LOCKED.write_text("false", encoding="utf-8")
    expect("the same process runs after that", overview.poll() is None, overview.poll())
    if overview.poll() is not None:
        overview = start("athanor-overview.service", TRACE)
        until(owned, 10)

    second = subprocess.run(
        [IN_UNIT, "athanor-overview.service", OVERVIEW],
        capture_output=True,
        text=True,
        timeout=60,
    )
    expect(
        "a second overview exits non-zero and the first keeps the name",
        second.returncode != 0 and owned() and overview.poll() is None,
        (second.returncode, second.stderr[-1000:]),
    )

    maps = Path(f"/proc/{overview.pid}/maps").read_text(
        encoding="utf-8", errors="replace"
    )
    expect("no libvulkan is mapped", "libvulkan" not in maps)
    expect("the overview still runs", overview.poll() is None)
    stop(overview, "the overview")

    ungranted = start("rig-overview-ungranted.service", UNGRANTED_TRACE)
    expect(
        "without its line of the allow-list it still owns os.athanor.Overview1",
        until(owned, 15),
    )
    held, answers = every_call_is("Failed", "athanor_workspace_manager_v1")
    expect(
        "without its line every call is Failed, naming the globals it lacks",
        held,
        answers,
    )
    expect("without its line it does not crash", ungranted.poll() is None)
    stop(ungranted, "the ungranted overview")
    without_a_session_bus()

    logind.terminate()
    logind.wait(timeout=10)


main()
sys.exit(1 if failures else 0)
