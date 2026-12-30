#!/usr/bin/python3
"""start_e2e.py [program...] - when a program of the shell says that it is ready, and what it does
without the permission for the top layers. Run by `rig.sh start-e2e [program...]` as RIG_HOLD of a
scene under athanor-sulphur; without arguments, every program of PROGRAMS.

Each program runs as its unit would, with a NOTIFY_SOCKET of this script's, and the owner of its
bus name is followed from before it starts. Each expectation is printed; the script exits 1 if one
fails.

- As athanor-<program>.service, which the compositor's allow-list names: it is ready within 5 s,
  owns its name, asked for a layer and still runs, and the screen is as before.
- As rig-<program>-ungranted.service, a unit with no line of the allow-list: it exits with an error
  within 15 s and never owned its name, its log names the permission it lacks and, where its unit
  is Type=notify, it never said that it was ready.
- Under sway with no output, since athanor-sulphur's headless backend always has one: it is ready
  within 5 s all the same, and asks for its layer once an output is there.
- The OSD with no output still answers who asks it something: a power-off counts down unseen and is
  carried out after its 60 s, the headset question is dropped and a pairing prompt is answered no.
  An output connected after that opens no dialog and starts no countdown. logind is FAKE_SESSION,
  on the container's own system bus, whose PowerOff only writes a line.

The dock draws a surface of its own and claims its bus name before it connects to the compositor,
which only keeps a second dock out (toolkit/unique.rs), so its expectations are its own:

- with the float preset it is ready within 5 s and asked for the probe of its permission; with the
  dock switched off or under the bar preset it is ready all the same and the screen is as before;
- without the permission it exits with an error within 15 s, never ready, and one line of its log
  names the permission; without a compositor it exits with an error too;
- on the running dock: a pointer button held on an icon while a window opens launches that
  application at its release; the keyboard's focus stays on its application when an icon appears
  before it, and on a window that gets the name of its application; a favourites file that cannot be read or written, and an opener whose component does
  not start, are told in a notification.

`rig.sh start-e2e dock` needs athanor-sal-pointer (build-toolkit-bins).
"""

import json
import os
import re
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path

from atspi_check import collect, find_application
from bar_e2e import buttons, menu_row_after
from dock_e2e import focused
from dock_roundtrip import layout
from orca_walk import cycle, wtype
from switcher_e2e import IN_UNIT, expect, failures, picture, until
from toolkit_layer_check import outputs, sway

# Each program's bus name, and whether its unit is Type=notify; a Type=dbus one is ready once it
# owns its name. A program that asks for the permission before it is ready is one line here.
PROGRAMS = {
    "launcher": ("os.athanor.Launcher1", True),
    "library": ("os.athanor.Library1", True),
    "osd": ("os.athanor.Osd1", False),
    "control-center": ("os.athanor.ControlCenter1", True),
    "dock": ("os.athanor.Dock", True),
}
REFUSED = "the compositor does not grant this program the top layers"
COUNTDOWN = 60
# A dialog's surface asks for the keyboard; the OSD's other surfaces never do.
DIALOG = re.compile(r"\.set_keyboard_interactivity\([12]\)")
SYSTEM_BUS = "unix:path=/run/dbus/system_bus_socket"
# logind as the OSD asks it, unlocked and with no inhibitor, and athanor-sessiond, whose unit this
# process runs in: once the OSD attached and "ask" is read, it asks for a power-off, the headset
# question and a pairing. Each line of argv[1] is [seconds, what, answer].
FAKE_SESSION = """
import json, os, sys, time
from gi.repository import Gio, GLib
SESSION = "/org/freedesktop/login1/session/c1"
NODE = Gio.DBusNodeInfo.new_for_xml(
    '<node><interface name="org.freedesktop.login1.User">'
    '<property name="Display" type="(so)" access="read"/></interface>'
    '<interface name="org.freedesktop.login1.Session">'
    '<property name="LockedHint" type="b" access="read"/></interface>'
    '<interface name="org.freedesktop.login1.Manager">'
    '<method name="Inhibit"><arg type="s" direction="in"/><arg type="s" direction="in"/>'
    '<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="h" direction="out"/>'
    '</method>'
    '<method name="ListInhibitors"><arg type="a(ssssuu)" direction="out"/></method>'
    '<method name="PowerOff"><arg type="b" direction="in"/></method></interface>'
    '<interface name="os.athanor.Agents1"><method name="AttachPrompt"/></interface></node>')
out = open(sys.argv[1], "a", encoding="utf-8")
def said(what, answer=None):
    out.write(json.dumps([time.monotonic(), what, answer]) + "\\n")
    out.flush()
def get(_connection, _sender, _path, _interface, name):
    return GLib.Variant("(so)", ("c1", SESSION)) if name == "Display" else GLib.Variant("b", False)
surface = []
def call(_connection, sender, _path, _interface, method, _parameters, invocation):
    said(method)
    if method == "Inhibit":
        read, write = os.pipe()
        fds = Gio.UnixFDList.new_from_array([write])
        invocation.return_value_with_unix_fd_list(GLib.Variant("(h)", (0,)), fds)
        return
    if method == "AttachPrompt":
        surface[:] = [sender]
    invocation.return_value(
        GLib.Variant("(a(ssssuu))", ([],)) if method == "ListInhibitors" else None)
def own(bus, name, objects):
    for path, interface in objects:
        bus.register_object(path, NODE.lookup_interface(interface), call, get, None)
    reply = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                          "RequestName", GLib.Variant("(su)", (name, 4)),
                          GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, -1, None)
    if reply.unpack()[0] != 1:
        raise SystemExit(f"{name} is owned by another process")
system = Gio.DBusConnection.new_for_address_sync(
    sys.argv[2],
    Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
    None, None)
session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
own(system, "org.freedesktop.login1", [
    ("/org/freedesktop/login1", "org.freedesktop.login1.Manager"),
    ("/org/freedesktop/login1/user/self", "org.freedesktop.login1.User"),
    (SESSION, "org.freedesktop.login1.Session")])
own(session, "os.athanor.Agents1", [("/os/athanor/Agents1", "os.athanor.Agents1")])
def ask(what, name, path, interface, arguments):
    def answered(bus, result):
        try:
            said(what, bus.call_finish(result).unpack())
        except GLib.Error as error:
            said(what, error.message)
    said("asked " + what)
    session.call(name, path, interface, what, arguments, None, Gio.DBusCallFlags.NONE,
                 GLib.MAXINT32, None, answered)
def asked(_stdin, _condition):
    sys.stdin.readline()
    osd = ("os.athanor.Osd1", "/os/athanor/Osd1", "os.athanor.Osd1")
    ask("AskPowerOff", *osd, None)
    ask("ConfirmHeadset", *osd, GLib.Variant("(u)", (1,)))
    ask("Ask", surface[0], "/os/athanor/PairingPrompt1", "os.athanor.PairingPrompt1",
        GLib.Variant("(usss)", (1, "confirm-pair", "Phone", "")))
    return False
GLib.io_add_watch(sys.stdin, GLib.IO_IN, asked)
said("ready")
GLib.MainLoop().run()
"""


class Start:
    """`program` started as `unit`, its READY=1 and its bus name followed from before it starts."""

    def __init__(self, program, unit, **environment):
        self.name, self.notifies = PROGRAMS[program]
        self.trace = Path(f"/out/start-e2e-{unit.removesuffix('.service')}.trace")
        self.owners = Path(f"/tmp/{unit}.owners")
        address = f"{os.environ['XDG_RUNTIME_DIR']}/{unit}.notify"
        self.notify = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
        self.notify.bind(address)
        self.notify.setblocking(False)
        self.said = b""
        with self.owners.open("w", encoding="utf-8") as out:
            self.monitor = subprocess.Popen(
                ["gdbus", "monitor", "--session", "--dest", self.name], stdout=out
            )
        # gdbus prints whether the name has an owner once it watches it. Without that line, "it
        # never owned its name" would hold with nobody watching, and an owner from before would
        # pass for this program.
        unowned = until(lambda: "does not have an owner" in self.owned(), 10)
        if not unowned or self.has_owned():
            sys.exit(
                f"start_e2e.py: gdbus does not follow {self.name}: {self.owned()!r}"
            )
        env = dict(os.environ, WAYLAND_DEBUG="1", NOTIFY_SOCKET=address, **environment)
        with self.trace.open("w", encoding="utf-8") as out:
            self.process = subprocess.Popen(
                [IN_UNIT, unit, f"/out/bin/athanor-{program}"],
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=out,
            )

    def owned(self):
        return self.owners.read_text(encoding="utf-8")

    def has_owned(self):
        return "is owned by" in self.owned()

    def has_notified(self):
        while True:
            try:
                self.said += self.notify.recv(4096) + b"\n"
            except BlockingIOError:
                return b"READY=1" in self.said

    def ready(self):
        return self.has_owned() and (self.has_notified() or not self.notifies)

    def log(self):
        return self.trace.read_text(encoding="utf-8", errors="replace")

    def asked(self):
        """Whether it asked the compositor for a layer surface."""
        return ".get_layer_surface(" in self.log()

    def wait(self, seconds):
        """Its exit code, or None when it still runs after `seconds`."""
        try:
            return self.process.wait(timeout=seconds)
        except subprocess.TimeoutExpired:
            return None

    def close(self):
        if self.process.poll() is None:
            self.process.terminate()
            if self.wait(10) is None:
                self.process.kill()
                self.process.wait(timeout=10)
        until(lambda: self.owned().rstrip().endswith("does not have an owner"), 5)
        self.monitor.terminate()
        self.monitor.wait(timeout=10)
        self.notify.close()


def granted(program):
    before = picture()
    start = Start(program, f"athanor-{program}.service")
    expect(
        f"{program}: with the permission it is ready within 5 s",
        until(start.ready, 5),
        (start.owned(), start.said, start.log()[-2000:]),
    )
    shown = picture()
    # A program may draw a moment after it said that it is ready.
    time.sleep(1)
    later = picture()
    expect(
        f"{program}: it draws nothing on the screen",
        shown == before and later == before,
        f"unchanged when ready: {shown == before}, 1 s later: {later == before}",
    )
    expect(
        f"{program}: it asked for a layer and still runs",
        start.asked() and start.process.poll() is None,
        (start.asked(), start.process.poll()),
    )
    start.close()


def ungranted(program):
    start = Start(program, f"rig-{program}-ungranted.service")
    code = start.wait(15)
    # gdbus writes what the bus tells it a moment later.
    time.sleep(1)
    expect(
        f"{program}: without the permission it exits with an error within 15 s",
        code is not None and code > 0,
        code,
    )
    if start.notifies:
        expect(
            f"{program}: it never said that it was ready",
            not start.has_notified(),
            start.said,
        )
    expect(
        f"{program}: it never owned {start.name}",
        start.monitor.poll() is None and not start.has_owned(),
        (start.monitor.poll(), start.owned()),
    )
    expect(
        f"{program}: its log names the permission",
        REFUSED in start.log(),
        start.log()[-2000:],
    )
    start.close()


PROBE = '"athanor-dock-probe"'
BROKEN = "schema = 1\n[output"
# A notification server that only writes down each summary, a line at a time.
FAKE_NOTIFICATIONS = """
import sys
from gi.repository import Gio, GLib
NODE = Gio.DBusNodeInfo.new_for_xml(
    '<node><interface name="org.freedesktop.Notifications"><method name="Notify">'
    '<arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>'
    '<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>'
    '<arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>'
    '<arg type="u" direction="out"/></method></interface></node>')
def call(_connection, _sender, _path, _interface, _method, parameters, invocation):
    with open(sys.argv[1], "a", encoding="utf-8") as out:
        out.write(parameters.unpack()[3] + "\\n")
    invocation.return_value(GLib.Variant("(u)", (1,)))
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
bus.register_object("/org/freedesktop/Notifications", NODE.interfaces[0], call, None, None)
Gio.bus_own_name_on_connection(bus, "org.freedesktop.Notifications", 0, None, None)
GLib.MainLoop().run()
"""


def dock_config():
    return Path(os.environ["XDG_CONFIG_HOME"]) / "athanor" / "bar"


def dock_layout(preset, panel, knob):
    dock_config().mkdir(parents=True, exist_ok=True)
    (dock_config() / "layout.toml").write_text(
        layout(preset, panel, knob), encoding="utf-8"
    )


def dock_start(unit, **environment):
    """A dock with no failed start behind it (SH8)."""
    record = Path(os.environ["XDG_RUNTIME_DIR"]) / "athanor-dock" / "failures"
    record.unlink(missing_ok=True)
    Path(f"{os.environ['XDG_RUNTIME_DIR']}/{unit}.notify").unlink(missing_ok=True)
    return Start("dock", unit, **environment)


def dock_granted():
    for preset, panel, knob, drawn in (
        ("float", "top", "visible", True),
        ("float", "top", "none", False),
        ("bar", "bottom", None, False),
    ):
        case = f"dock, {preset} preset, dock {knob or 'by the preset'}"
        dock_layout(preset, panel, knob)
        before = picture()
        start = dock_start("athanor-dock.service")
        expect(
            f"{case}: with the permission it is ready within 5 s",
            until(start.ready, 5),
            (start.said, start.log()[-2000:]),
        )
        # The dock that is drawn is the control: the pictures of the others would show one.
        seen = until(lambda: picture() != before, 5) if drawn else picture() != before
        # As in `granted`, it may draw, or end, a moment later.
        time.sleep(1)
        later = picture() != before
        expect(
            f"{case}: {'it stays' if drawn else 'nothing new'} on the screen",
            bool(seen) == later == drawn,
            f"seen when ready: {seen}, 1 s later: {later}",
        )
        expect(
            f"{case}: it asked for the probe of its permission and still runs",
            PROBE in start.log() and start.process.poll() is None,
            start.process.poll(),
        )
        start.close()


def dock_refused(case, unit, message, **environment):
    dock_layout("float", "top", "visible")
    start = dock_start(unit, **environment)
    code = start.wait(15)
    expect(
        f"dock: {case} it exits with an error within 15 s",
        code is not None and code > 0,
        code,
    )
    expect(
        f"dock: {case} it never said that it was ready",
        not start.has_notified(),
        start.said,
    )
    named = [line for line in start.log().splitlines() if message in line]
    expect(
        f"dock: {case} one line of its log says why",
        len(named) == 1,
        (named, start.log()[-2000:]),
    )
    start.close()


class Pointer:
    def __init__(self):
        self.process = subprocess.Popen(
            [IN_UNIT, "rig-pointer.service", "/out/bin/athanor-sal-pointer"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )

    def __call__(self, command):
        print(command, file=self.process.stdin, flush=True)
        if self.process.stdout.readline().strip() != "ok":
            sys.exit(f"start_e2e.py: the pointer did not {command}")

    def close(self):
        self.process.stdin.close()
        self.process.wait(timeout=10)


def dock_origin(start, pointer):
    """Where the dock's surface starts on the output: from the place its own trace gives a
    pointer put on a known point of it."""
    point = (640, 770)
    pointer("move 10 10")
    place = re.compile(
        r"wl_pointer[#@]\d+\.(?:enter|motion),? \([^)]*?(-?\d+\.\d+), (-?\d+\.\d+)\)"
    )
    # Only a place told from now on: the trace keeps those of earlier surfaces.
    time.sleep(0.5)
    seen = len(place.findall(start.log()))
    pointer(f"move {point[0]} {point[1]}")
    if not until(lambda: len(place.findall(start.log())) > seen, 5):
        sys.exit("start_e2e.py: the pointer did not reach the dock")
    x, y = place.findall(start.log())[-1]
    return point[0] - float(x), point[1] - float(y)


def dock_in_use():
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    config = dock_config()
    favorites = config / "favorites.toml"
    lock = config / ".favorites.toml.lock"
    applications = Path(os.environ["XDG_DATA_HOME"]) / "applications"
    applications.mkdir(parents=True, exist_ok=True)
    ids = {}
    for name in ("One", "Two", "Three"):
        ids[name] = f"os.athanor.Rig{name}.desktop"
        (applications / ids[name]).write_text(
            f"[Desktop Entry]\nType=Application\nName=Rig {name}\n"
            f"Exec=/usr/bin/touch {config}/launched-{name}\n",
            encoding="utf-8",
        )

    # The entry of cc_window.py 1, which names its button on the dock. A launch of it leaves a
    # file, as the others', and no window.
    (applications / "org.athanor.CcWindow1.desktop").write_text(
        "[Desktop Entry]\nType=Application\nName=CC Window\n"
        f"Exec=/usr/bin/touch {config}/launched-CC\n",
        encoding="utf-8",
    )

    def pin(*names):
        listed = ", ".join(f'"{ids[name]}"' for name in names)
        favorites.write_text(f"schema = 1\nfavorites = [{listed}]\n", encoding="utf-8")

    heard = Path("/out/start-e2e-notifications.log")
    heard.write_text("", encoding="utf-8")
    server = subprocess.Popen(
        ["/usr/bin/python3", "-c", FAKE_NOTIFICATIONS, str(heard)]
    )

    def told():
        return heard.read_text(encoding="utf-8").splitlines()

    def expect_told(summary, what):
        expect(
            f"dock: {what} is told: {summary!r}",
            until(lambda: summary in told(), 5),
            told(),
        )

    def launched():
        return sorted(
            [path.name.removeprefix("launched-") for path in config.glob("launched-*")]
            + [
                line.split()[1]
                for line in told()
                if line.startswith(("Rig ", "CC ")) and line.endswith("could not start")
            ]
        )

    def open_window():
        """cc_window.py 1, and whether the dock's compositor client was told its title."""
        title = 'title, (Some("cc-window-1"))'
        seen = start.log().count(title)
        window = subprocess.Popen(
            ["python3", "/repo/forge/test/shell/cc_window.py", "1"]
        )
        came = until(lambda: start.log().count(title) > seen, 10)
        # The window's other properties follow its title at once.
        time.sleep(0.5)
        return window, came

    subprocess.run(
        "busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status"
        " IsEnabled b true".split(),
        check=True,
        timeout=10,
    )
    dock_layout("float", "top", "visible")
    pin("Two")
    start = dock_start("athanor-dock.service")
    app = find_application(Atspi, "athanor-dock")

    def shown(name):
        return until(lambda: app and buttons(app, Atspi, name), 10)

    if not until(start.ready, 5) or not shown("Rig Two"):
        expect("dock: it shows its pinned application", False, start.log()[-2000:])
        start.close()
        server.terminate()
        server.wait(timeout=10)
        return

    # The focus while an icon appears before its own: a place in the row would give Rig One.
    def focus():
        return [
            node.get_name() for node in collect(app, lambda node: focused(node, Atspi))
        ]

    def reach(name):
        # The way goes through the windows too: one step from the dock would leave it.
        for _ in range(4):
            if focus():
                break
            cycle()
            time.sleep(0.5)
        for _ in range(8):
            if focus() == [name]:
                break
            subprocess.run([*wtype(), "-k", "Tab"], check=True, timeout=10)
            time.sleep(0.5)
        return focus()

    reached = reach("Rig Two")
    pin("One", "Two")
    added = shown("Rig One")
    time.sleep(1)
    expect(
        "dock: the focus stays on its application when an icon appears before it",
        reached == ["Rig Two"] and added and focus() == ["Rig Two"],
        (reached, added, focus()),
    )

    pin("Two")
    until(lambda: not buttons(app, Atspi, "Rig One"), 10)

    # The focus on a window that then tells the name of its application: its entry is another
    # application's, and the next icon is the library's.
    unnamed, named = "org.athanor.CcWindow2: cc-window-2", "CC Window: cc-window-2"
    window = subprocess.Popen(["python3", "/repo/forge/test/shell/cc_window.py", "2"])
    came = shown(unnamed)
    time.sleep(1)
    reached = reach(unnamed)
    window.send_signal(signal.SIGUSR2)
    renamed = shown(named)
    time.sleep(1)
    expect(
        "dock: the focus stays on a window that gets the name of its application",
        came and reached == [unnamed] and renamed and focus() == [named],
        (came, reached, renamed, focus()),
    )
    window.terminate()
    window.wait(timeout=10)
    until(lambda: not buttons(app, Atspi, named), 10)

    # A click under way while a window opens: the island grows after the icon and, centred,
    # moves it left by half an icon, so a point near its left edge stays on it.
    pointer = Pointer()
    origin = dock_origin(start, pointer)
    at = buttons(app, Atspi, "Rig Two")[0].get_extents(Atspi.CoordType.WINDOW)
    x = round(origin[0] + at.x + at.width * 0.15)
    y = round(origin[1] + at.y + at.height / 2)
    pointer(f"move {x} {y}")
    time.sleep(0.5)
    # The control: with nothing changing, a click at this point launches.
    pointer("press 272")
    pointer("release 272")
    expect("dock: a click launches its application", until(launched, 5), told())
    time.sleep(1)
    (config / "launched-Two").unlink(missing_ok=True)
    heard.write_text("", encoding="utf-8")
    pointer("press 272")
    # The window is there before the release; its icon waits for it.
    window, came = open_window()
    pointer("release 272")
    until(launched, 5)
    time.sleep(1)
    opened = shown("CC Window: cc-window-1")
    expect(
        "dock: a press held while a window opens launches that application at its release",
        came and opened and launched() == ["Two"],
        (came, opened, launched()),
    )
    pointer("move 10 10")
    window.terminate()
    window.wait(timeout=10)
    until(lambda: not buttons(app, Atspi, "CC Window: cc-window-1"), 10)

    # The same while the pointer moves by a pixel: the press is not a drag of the icon that
    # the island's move would have put under it.
    pin("One", "Two", "Three")
    shown("Rig Three")
    time.sleep(1)
    origin = dock_origin(start, pointer)
    at = buttons(app, Atspi, "Rig Two")[0].get_extents(Atspi.CoordType.WINDOW)
    x = round(origin[0] + at.x + at.width * 0.75)
    y = round(origin[1] + at.y + at.height / 2)
    for path in config.glob("launched-*"):
        path.unlink()
    heard.write_text("", encoding="utf-8")
    before = favorites.read_text(encoding="utf-8")
    pointer(f"move {x} {y}")
    time.sleep(0.5)
    pointer("press 272")
    window, came = open_window()
    pointer(f"move {x + 1} {y}")
    time.sleep(0.5)
    pointer("release 272")
    until(launched, 5)
    time.sleep(1)
    opened = shown("CC Window: cc-window-1")
    expect(
        "dock: a press moved by a pixel while a window opens launches its application",
        came and opened and launched() == ["Two"],
        (came, opened, launched()),
    )
    expect(
        "dock: and the favourites keep their order",
        favorites.read_text(encoding="utf-8") == before,
        favorites.read_text(encoding="utf-8"),
    )
    pointer("move 10 10")
    window.terminate()
    window.wait(timeout=10)
    until(lambda: not buttons(app, Atspi, "CC Window: cc-window-1"), 10)

    # The pressed application's own window opens while its button is held: the release shows
    # that window, not minimised, and starts no second instance.
    favorites.write_text(
        'schema = 1\nfavorites = ["org.athanor.CcWindow1.desktop"]\n', encoding="utf-8"
    )
    shown("CC Window")
    time.sleep(1)
    origin = dock_origin(start, pointer)
    at = buttons(app, Atspi, "CC Window")[0].get_extents(Atspi.CoordType.WINDOW)
    for path in config.glob("launched-*"):
        path.unlink()
    heard.write_text("", encoding="utf-8")
    pointer(
        f"move {round(origin[0] + at.x + at.width / 2)}"
        f" {round(origin[1] + at.y + at.height / 2)}"
    )
    time.sleep(0.5)
    pointer("press 272")
    window, came = open_window()
    seen = len(start.log())
    pointer("release 272")
    time.sleep(3)
    asked = re.findall(r"toplevel_actions_v1[@#]\d+\.(\w+)\(", start.log()[seen:])
    expect(
        "dock: a press on an application whose window opens starts no second instance",
        came and launched() == [],
        (came, launched()),
    )
    expect("dock: and it shows that window", asked == ["activate"], asked)
    pointer("move 10 10")
    window.terminate()
    window.wait(timeout=10)
    pointer.close()
    pin("Two")
    until(lambda: not buttons(app, Atspi, "Rig Three"), 10)

    favorites.write_text(BROKEN, encoding="utf-8")
    expect_told("The favourites could not be read", "an unreadable favourites file")
    expect(
        "dock: and the file is left as it is",
        favorites.read_text(encoding="utf-8") == BROKEN,
    )
    pin("Two")
    shown("Rig Two")
    lock.unlink(missing_ok=True)
    lock.mkdir()
    window = subprocess.Popen(["python3", "/repo/forge/test/shell/cc_window.py", "1"])
    shown("CC Window: cc-window-1")
    # A second window: with two, a press opens the button's menu (BR7).
    subprocess.run(
        ["python3", "/repo/forge/test/shell/cc_window.py", "1"], check=True, timeout=10
    )
    row = shown("CC Window (2 windows)") and menu_row_after(
        app, Atspi, "CC Window (2 windows)", "Pin to Dock"
    )
    before = favorites.read_text(encoding="utf-8")
    if row:
        row.do_action(0)
    expect("dock: the menu of two windows offers Pin to Dock", bool(row))
    expect_told("The favourites could not be saved", "a pin that cannot be saved")
    expect(
        "dock: and the file is as it was",
        favorites.read_text(encoding="utf-8") == before,
    )
    lock.rmdir()
    window.terminate()
    window.wait(timeout=10)

    if shown("Launcher"):
        buttons(app, Atspi, "Launcher")[0].do_action(0)
    expect_told("Launcher could not start", "a launcher that does not open")
    start.close()
    server.terminate()
    server.wait(timeout=10)


def dock():
    if not Path("/out/bin/athanor-sal-pointer").exists():
        sys.exit(
            "start_e2e.py: the dock's scene needs athanor-sal-pointer: run rig.sh build-toolkit-bins first"
        )
    dock_granted()
    dock_refused("without the permission", "rig-dock-ungranted.service", REFUSED)
    dock_refused(
        "without a compositor",
        "rig-dock-no-compositor.service",
        "no compositor",
        WAYLAND_DISPLAY="wayland-none",
    )
    dock_in_use()


def start_sway():
    runtime = Path(os.environ["XDG_RUNTIME_DIR"]) / "sway"
    runtime.mkdir(mode=0o700)
    env = dict(
        os.environ,
        XDG_RUNTIME_DIR=str(runtime),
        WLR_BACKENDS="headless",
        WLR_RENDERER="pixman",
        WLR_LIBINPUT_NO_DEVICES="1",
    )
    with open("/out/start-e2e-sway.log", "w", encoding="utf-8") as log:
        compositor = subprocess.Popen(
            ["sway", "-c", "/dev/null"], env=env, stdout=log, stderr=log
        )

    def sockets():
        return [*runtime.glob("sway-ipc.*.sock")][:1] + [*runtime.glob("wayland-[0-9]")]

    if not until(lambda: len(sockets()) == 2, 10):
        sys.exit("start_e2e.py: sway did not start; see start-e2e-sway.log")
    os.environ["SWAYSOCK"] = str(sockets()[0])
    return compositor, str(sockets()[1])


def without_an_output(program, display):
    for output in outputs():
        sway("output", output, "unplug")
    start = Start(program, f"rig-{program}-no-output.service", WAYLAND_DISPLAY=display)
    expect(
        f"{program}: without an output it is ready within 5 s",
        until(start.ready, 5) and not outputs(),
        (outputs(), start.owned(), start.said, start.log()[-2000:]),
    )
    seen = len(start.log())
    sway("create_output")
    expect(
        f"{program}: at the first output it asks for its layer, which it is given",
        until(
            lambda: (
                ".get_layer_surface(" in start.log()[seen:]
                and ".attach(wl_buffer" in start.log()[seen:]
            ),
            5,
        ),
        start.log()[seen:][-2000:],
    )
    expect(f"{program}: it still runs", start.wait(1) is None, start.process.poll())
    start.close()


def calls_without_an_output(display):
    for output in outputs():
        sway("output", output, "unplug")
    heard = Path("/out/start-e2e-session.log")
    heard.write_text("", encoding="utf-8")

    def lines(what):
        text = heard.read_text(encoding="utf-8")
        return [line for line in map(json.loads, text.splitlines()) if line[1] == what]

    session = subprocess.Popen(
        [IN_UNIT, "athanor-sessiond.service", "/usr/bin/python3", "-c", FAKE_SESSION]
        + [str(heard), SYSTEM_BUS],
        stdin=subprocess.PIPE,
        text=True,
    )
    if not until(lambda: lines("ready"), 10):
        sys.exit("start_e2e.py: the fake logind and athanor-sessiond did not start")
    start = Start(
        "osd",
        "rig-osd-calls.service",
        WAYLAND_DISPLAY=display,
        DBUS_SYSTEM_BUS_ADDRESS=SYSTEM_BUS,
    )
    expect(
        "osd: without an output it is ready and attached to athanor-sessiond",
        until(lambda: start.ready() and lines("AttachPrompt"), 10) and not outputs(),
        (start.owned(), start.log()[-2000:]),
    )
    print("ask", file=session.stdin, flush=True)
    for what, answer in (("AskPowerOff", []), ("ConfirmHeadset", []), ("Ask", [False])):
        expect(
            f"osd: without an output {what} is answered {answer} within 5 s",
            until(lambda what=what: lines(what), 5) and lines(what)[0][2] == answer,
            lines(what),
        )
    until(lambda: lines("PowerOff"), COUNTDOWN + 5)
    after = [
        round(line[0] - lines("asked AskPowerOff")[0][0]) for line in lines("PowerOff")
    ]
    expect(
        f"osd: the power-off is carried out once, {COUNTDOWN} s after the call",
        after in ([COUNTDOWN], [COUNTDOWN + 1]),
        after,
    )
    seen, carried_out = len(start.log()), len(after)
    sway("create_output")
    # As long as a countdown that started now would run.
    until(lambda: len(lines("PowerOff")) > carried_out, COUNTDOWN + 5)
    shown = start.log()[seen:]
    expect(
        "osd: an output connected later opens no dialog for the old calls",
        # The layer it asks for at the first output says that it saw this one.
        ".get_layer_surface(" in shown and not DIALOG.search(shown),
        DIALOG.findall(shown) or shown[-2000:],
    )
    expect(
        "osd: nor does it start their countdown",
        # Without the fake logind nobody would write a second power-off.
        len(lines("PowerOff")) == carried_out and session.poll() is None,
        (
            [round(line[0] - time.monotonic()) for line in lines("PowerOff")],
            session.poll(),
        ),
    )
    expect("osd: it still runs", start.process.poll() is None, start.process.poll())
    start.close()
    session.terminate()
    session.wait(timeout=10)


def main():
    programs = sys.argv[1:] or PROGRAMS
    for program in programs:
        if program == "dock":
            dock()
        else:
            granted(program)
            ungranted(program)
    compositor, display = start_sway()
    for program in programs:
        without_an_output(program, display)
    if "osd" in programs:
        calls_without_an_output(display)
    compositor.terminate()
    compositor.wait(timeout=10)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
