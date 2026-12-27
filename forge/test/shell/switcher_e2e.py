#!/usr/bin/python3
"""switcher_e2e.py - athanor-switcher under athanor-sulphur (doc_overview.md OV28 step 3; the
acceptance of section 8, item 12; OV21 and OV28 step 4). Run by `rig.sh switcher-e2e` as
RIG_HOLD of two scenes, Sulphur on a headless output, then with
RIG_NESTED=1 nested in sway's window, whose client is the first of three test windows
(cc_window.py); the switcher starts, then the other two open and are activated in turn, so
that the order of use is 3, 2, 1.

The switcher runs as athanor-switcher.service from /usr/bin/athanor-switcher (in-unit.sh), so the
compositor grants it its globals by the shipped allow-list line, and is called on the session
bus as athanor-sulphur's binding calls it, with gdbus. The windows are read and their activation seen through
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
- The switcher's system bus is a Relay: once it cut the connection the lock state is read on,
  the bus still up, a call is answered again.
- The session bus away for 30 s (without_the_bus): the switcher, granted or not, stays the same
  process, with no card and next to no processor time, and ends once, with a failure, when the
  bus is back; SIGTERM meanwhile ends it cleanly within a second. A card that was open is gone
  from the screen too, not from the switcher's trace alone.

Alt held through wtype's virtual keyboard does not reach the card: it closes as on a quick
press. So the keys run nested, where Sulphur reads sway's virtual keyboard as its own physical
one (lock_e2e.py, SwayKeyboard), and Sulphur's own bindings make the calls:

- Alt+Tab, a quick press, activates cc-window-2, the window used before; Alt+Shift+Tab, a quick
  press, then activates the last of the order, cc-window-1 (OV24).
- Alt held with Tab pressed twice, then released, activates the window two places back,
  cc-window-3.
- A card held open by Alt closes when the session bus goes away.

With `--hold <command>...`, nested, the setup above is followed by Alt held and Tab: with the
card open on cc-window-2, the command runs (`rig.sh atspi switcher` reads the AT-SPI tree), then
Escape closes the card and Alt is released; the script exits with the command's code. With
`--orca <transcript>`, nested, Orca's transcript of OV25 is recorded through orca_walk.py: Alt+Tab
held, Tab, Shift+Tab, Escape; then Alt+Tab held, Tab, Alt released; then Alt+Tab held, Tab,
Enter.
"""

import json
import os
import re
import signal
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
NESTED = bool(os.environ.get("RIG_NESTED"))
IN_UNIT = str(HERE / "in-unit.sh")
SWITCHER = "/out/bin/athanor-switcher"
PROBE = "/out/bin/cc-probe"
WINDOW = str(HERE / "cc_window.py")
TRACE = Path(f"/out/{os.environ.get('RIG_TAG', 'switcher-e2e')}.trace")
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
# Evdev codes of the keys pressed nested.
ALT, SHIFT, TAB, ESCAPE, ENTER = 56, 42, 15, 1, 28
failures = []


def expect(what, holds, detail=""):
    print(("ok   " if holds else "FAIL ") + what)
    if not holds:
        failures.append(what)
        if detail not in ("", None):
            print("     " + str(detail), file=sys.stderr)


class Relay:
    """A socket in front of the bus at `target`: `cut` closes the connections made through it,
    while the bus and every other client stay up."""

    def __init__(self, path, target):
        Path(path).unlink(missing_ok=True)
        self.address = f"unix:path={path}"
        self.target = target
        self.ends = []
        self.lock = threading.Lock()
        self.listener = socket.socket(socket.AF_UNIX)
        self.listener.bind(path)
        self.listener.listen()
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while True:
            client, _ = self.listener.accept()
            bus = socket.socket(socket.AF_UNIX)
            bus.connect(self.target)
            with self.lock:
                self.ends += [client, bus]
            for source, sink in ((client, bus), (bus, client)):
                threading.Thread(target=self.pump, args=(source, sink), daemon=True).start()

    @staticmethod
    def pump(source, sink):
        try:
            while data := source.recv(65536):
                sink.sendall(data)
        except OSError:
            pass  # The other direction closed first, or `cut` did.
        for end in (source, sink):
            try:
                end.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass  # Already closed.

    def cut(self):
        """Closes every connection: how many there were."""
        with self.lock:
            ends, self.ends = self.ends, []
        for end in ends:
            try:
                end.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass  # Its client had left.
        return len(ends) // 2


class OwnBus:
    """A session bus of one client, which `stop` takes away and `start` brings back."""

    def __init__(self, name):
        self.path = Path(f"/tmp/{name}.bus")
        self.address = f"unix:path={self.path}"
        self.start()

    def start(self):
        self.path.unlink(missing_ok=True)
        self.daemon = subprocess.Popen(
            ["dbus-daemon", "--session", "--nofork", f"--address={self.address}"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        until(self.path.exists, 10)

    def stop(self):
        self.daemon.terminate()
        self.daemon.wait(timeout=10)


def picture():
    """The output as the compositor draws it; -strip leaves no date, so that equal pictures are
    equal bytes."""
    path = "/out/without-the-bus.png"
    subprocess.run([IN_UNIT, "rig-grim.service", "/usr/bin/grim", path], check=True, timeout=10)
    return subprocess.run(["magick", path, "-strip", "png:-"], check=True, capture_output=True,
                          timeout=10).stdout


class Client:
    """A program on a session bus of its own, for without_the_bus. The compositor grants its
    globals to the first process of a unit alone: one granted client runs at a time."""

    def __init__(self, what, unit, binary, trace, ends=None):
        self.what, self.trace, self.ends = what, trace, ends
        # The output before a surface of this client covered it, for one that opens any.
        self.plain = None
        self.bus = OwnBus(trace.stem)
        env = dict(os.environ, WAYLAND_DEBUG="1", DBUS_SESSION_BUS_ADDRESS=self.bus.address)
        with trace.open("w", encoding="utf-8") as out:
            self.process = subprocess.Popen([IN_UNIT, unit, binary], env=env,
                                            stdout=subprocess.DEVNULL, stderr=out)

    def granted(self):
        return "the compositor does not grant" not in self.trace.read_text(encoding="utf-8")

    def layers(self):
        """Its layer surfaces open now, by its own trace; they alone can hold the keyboard."""
        text = self.trace.read_text(encoding="utf-8", errors="replace")
        made = len(re.findall(r"-> zwlr_layer_shell_v1[@#]\d+\.get_layer_surface\(", text))
        return made - len(re.findall(r"-> zwlr_layer_surface_v1[@#]\d+\.destroy\(", text))

    def runs(self):
        return self.process.poll() is None

    def cpu(self):
        """The processor time used so far, in seconds."""
        stat = Path(f"/proc/{self.process.pid}/stat").read_text(encoding="utf-8")
        user, system = stat.rpartition(")")[2].split()[11:13]
        return (int(user) + int(system)) / os.sysconf("SC_CLK_TCK")

    def wait(self, seconds):
        """Its exit code, or None when it still runs after `seconds`."""
        try:
            return self.process.wait(timeout=seconds)
        except subprocess.TimeoutExpired:
            return None

    def close(self):
        if self.runs():
            self.process.kill()
        self.process.wait(timeout=10)
        self.bus.stop()


# The processor time a program may use while it waits for its bus: it sleeps, but for the dozen
# attempts to open it.
WAITING_CPU = 0.2


def without_the_bus(clients, seconds, clean):
    """Takes the session bus of every client away for `seconds`. One with `ends` set gets SIGTERM
    after that many, and ends with a code of `clean`; the others end when the bus is back."""
    for client in clients:
        client.bus.stop()
    lost = time.monotonic()
    for client in clients:
        expect(f"{client.what}: without its bus it keeps no surface open, and runs",
               until(lambda c=client: c.layers() == 0, 3) and client.runs(),
               (client.layers(), client.process.poll()))
        # A request is in the trace once queued: only the compositor says that it was sent.
        if client.plain:
            expect(f"{client.what}: nothing of it is left on the screen",
                   until(lambda c=client: picture() == c.plain, 3))
    running = [client for client in clients if client.runs()]
    used = {client: client.cpu() for client in running}

    def rested(client):
        cost = client.cpu() - used[client]
        expect(f"{client.what}: it used at most {WAITING_CPU} s of processor time meanwhile",
               cost <= WAITING_CPU, cost)
        print(f"     {cost:.2f} s in {time.monotonic() - lost:.0f} s")

    for client in sorted((c for c in running if c.ends), key=lambda c: c.ends):
        time.sleep(max(0, lost + client.ends - time.monotonic()))
        rested(client)
        client.process.terminate()
        code = client.wait(1)
        expect(f"{client.what}: SIGTERM ends it cleanly within a second", code in clean, code)
    waiting = [client for client in running if not client.ends]
    time.sleep(max(0, lost + seconds - time.monotonic()))
    for client in waiting:
        expect(f"{client.what}: the same process runs after {seconds} s", client.runs(),
               client.process.poll())
        if client.runs():
            rested(client)
    for client in waiting:
        client.bus.start()
    for client in waiting:
        # The longest wait between two attempts is five seconds.
        code = client.wait(8)
        expect(f"{client.what}: it ends with a failure once the bus is back",
               code is not None and code > 0, code)
    for client in clients:
        client.close()


def call(method, bus=None):
    """Calls the switcher as athanor-sulphur's binding does, on the session bus or on the one at
    `bus`: its return code and stderr."""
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
        env=on(bus),
        capture_output=True,
        text=True,
        timeout=10,
    )
    return run.returncode, run.stderr.strip()


def on(bus):
    """The environment, with the bus at `bus` for the session's when one is given."""
    return dict(os.environ, DBUS_SESSION_BUS_ADDRESS=bus) if bus else None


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


def start():
    """The switcher, the fake logind and three windows used in the order 3, 2, 1."""
    # The switcher starts with cc-window-1 alone, so that it sees the next two open and
    # activated: its order of use is then 3, 2, 1 (OV23).
    system = Relay("/tmp/switcher-e2e.system", "/run/dbus/system_bus_socket")
    env = dict(os.environ, WAYLAND_DEBUG="1", DBUS_SYSTEM_BUS_ADDRESS=system.address)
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

    return switcher, logind, system


def by_gdbus(switcher, system):
    """The calls as gdbus makes them: quick presses, 100 openings, and the lock."""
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

    cut = system.cut()
    expect("the lock state was read through the relay, which cut it", cut > 0, cut)
    expect("a call is answered again once that connection closed",
           until(lambda: call("Next")[0] == 0, 5), call("Next"))
    expect("the same process runs after that", switcher.poll() is None, switcher.poll())
    end(switcher)

    def client(grant, ends=None):
        unit = f"{'athanor' if grant == 'granted' else 'rig-ungranted'}-switcher.service"
        client = Client(
            f"the {grant} switcher{' that is stopped' if ends else ''}", unit, SWITCHER,
            Path(f"/out/switcher-e2e-{grant}-{'stopped' if ends else 'waits'}.trace"), ends)
        expect(f"{client.what} owns its name on a bus of its own",
               until(lambda: owned(client.bus.address), 10))
        expect(f"{client.what} is {grant}", client.granted() == (grant == "granted"))
        return client

    # systemd counts an end by SIGTERM itself as clean too (systemd.service(5)).
    clean = (0, -signal.SIGTERM)
    without_the_bus([client("granted"), client("ungranted"), client("ungranted", 10)], 30, clean)
    without_the_bus([client("granted", 10)], 10, clean)


def end(switcher):
    switcher.terminate()
    switcher.wait(timeout=10)


def card_open():
    made, gone, _ = layer_counts()
    return made > gone


def by_keys(keyboard, switcher):
    """Sulphur's bindings, pressed on sway's keyboard."""
    keyboard.send((ALT, 1), (TAB, 1), (TAB, 0), (ALT, 0))
    expect("Alt+Tab, a quick press, activates the window used before: cc-window-2",
           until(lambda: active() == "cc-window-2", 5), active())
    keyboard.send((ALT, 1), (SHIFT, 1), (TAB, 1), (TAB, 0), (SHIFT, 0), (ALT, 0))
    expect("Alt+Shift+Tab, a quick press, activates the last of the order: cc-window-1",
           until(lambda: active() == "cc-window-1", 5), active())
    keyboard.send((ALT, 1), (TAB, 1), (TAB, 0))
    expect("Alt held with Tab keeps the card open", until(card_open, 5), layer_counts())
    keyboard.send((TAB, 1), (TAB, 0))
    time.sleep(1)
    keyboard.send((ALT, 0))
    expect("Tab twice with Alt held, then Alt released, activates cc-window-3",
           until(lambda: active() == "cc-window-3", 5) and until(lambda: not card_open(), 5),
           (active(), layer_counts()))

    end(switcher)
    client = Client("the switcher with its card held open", "athanor-switcher.service", SWITCHER,
                    Path("/out/switcher-e2e-held.trace"))
    until(lambda: owned(client.bus.address), 10)
    client.plain = picture()
    keyboard.send((ALT, 1))
    code, error = call("Next", client.bus.address)
    expect("Alt held keeps the card of a call open",
           code == 0 and until(lambda: client.layers() == 1, 5)
           and until(lambda: picture() != client.plain, 3), (code, error, client.layers()))
    without_the_bus([client], 3, ())
    keyboard.send((ALT, 0))


def hold(keyboard, command):
    """Alt+Tab held while `command` runs: its return code."""
    keyboard.send((ALT, 1), (TAB, 1), (TAB, 0))
    expect("Alt held with Tab keeps the card open", until(card_open, 5), layer_counts())
    time.sleep(2)
    code = subprocess.run(command, check=False).returncode
    # atspi_compare.py takes "focused" for a momentary state: focus at map is proven here (OV25).
    if path := os.environ.get("ATSPI_TRANSCRIPT"):
        rows = [node for node in json.loads(Path(path).read_text(encoding="utf-8"))
                if node["role"] == "list item"]
        expect("the tree's selected row, cc-window-2, is focused at map",
               any("cc-window-2" in row["name"] and {"selected", "focused"} <= set(row["states"])
                   for row in rows), rows)
    keyboard.send((ESCAPE, 1), (ESCAPE, 0), (ALT, 0))
    expect("Escape closes the card and leaves cc-window-3 activated",
           until(lambda: not card_open(), 5) and active() == "cc-window-3",
           (active(), layer_counts()))
    return code


def orca(keyboard, transcript):
    """OV25's walk under Orca, through orca_walk.py: its return code."""
    import orca_walk

    pause = orca_walk.PAUSE

    def keys(*steps):
        for step in steps:
            keyboard.send(*step)
            time.sleep(pause)

    def walk():
        held_tab = [(ALT, 1), (TAB, 1), (TAB, 0)]
        tab = [(TAB, 1), (TAB, 0)]
        keys(held_tab, tab, [(SHIFT, 1), (TAB, 1), (TAB, 0), (SHIFT, 0)],
             [(ESCAPE, 1), (ESCAPE, 0)], [(ALT, 0)])
        keys(held_tab, tab, [(ALT, 0)])
        keys(held_tab, tab, [(ENTER, 1), (ENTER, 0)], [(ALT, 0)])
        return None

    return orca_walk.main([transcript], before=walk)


def main(argv):
    switcher, logind, system = start()
    code = 0
    try:
        if not NESTED:
            by_gdbus(switcher, system)
        else:
            from lock_e2e import SwayKeyboard

            with SwayKeyboard() as keyboard:
                if argv[:1] == ["--hold"]:
                    code = hold(keyboard, argv[1:])
                elif argv[:1] == ["--orca"]:
                    code = orca(keyboard, argv[1])
                else:
                    by_keys(keyboard, switcher)
    finally:
        LOCKED.write_text("false", encoding="utf-8")
        logind.terminate()
        logind.wait(timeout=10)
        end(switcher)
    return code or (1 if failures else 0)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
