#!/usr/bin/python3
"""lock_e2e.py - athanor-lock under athanor-sulphur (doc_lock_and_prompts.md, LP3, LP6, LP8,
LP10; LP18 step 2). Run by `rig.sh lock-e2e` as RIG_HOLD of two scenes:
Sulphur on two headless outputs, then, with RIG_NESTED=1, Sulphur nested
in sway's window.

The lock talks to the real path, never overridden: a fake logind owns org.freedesktop.login1 on
the dbus-daemon session.sh runs at /run/dbus/system_bus_socket. It names its session the user's
Display, a Wayland session of this uid; it keeps LockedHint as SetLockedHint sets it, answers
Inhibit with a pipe's end, and emits Lock and Unlock when this script asks.

The lock runs as athanor-lock.service from /usr/bin/athanor-lock (in-unit.sh), so the
compositor grants it the session lock by the shipped allow-list line. Its WAYLAND_DEBUG trace
must show, in order:

- at start, with LockedHint false: the sleep inhibitor, and no lock;
- after logind's Lock: LockedHint true, the compositor's `locked`, and one live lock surface on
  each output; then, at rest for 10 s, under 1% of a CPU;
- while locked, no process of the same uid that is not the lock's ancestor reaches its memory
  (D42, D47, #1558): the lock is not dumpable, so reading its /proc/<pid>/environ is refused
  where a dumpable control's is allowed, and PTRACE_ATTACH is refused;
- after `kill -9` while locked: a new instance locks at once from LockedHint, with one lock
  surface on each output;
- after logind's Unlock: `unlock_and_destroy`, no lock surface, LockedHint false, and the lock
  still running;
- started while logind prepares a sleep, LockedHint false and the inhibitor refused: it locks
  every output at once and runs on, and takes the inhibitor when the sleep is over (LP4);
- the system bus ended and started again, at once and after 3 s: an unlocked lock runs on and
  locks every output at the return; a held one keeps its lock surfaces throughout (LP10);
- a compositor of its own killed while the bus is away: the held lock ends with a failure and
  unlocks nothing (LP10).

Sulphur delivers no virtual or injected key while the session is locked (athanor-sulphur's
lock.rs, `drops_key`), and the headless backend has no physical keyboard. So the password steps
run in the nested scene, where Sulphur reads sway's keys from its winit backend as physical: a
virtual keyboard on sway types evdev codes of the us layout (`type_keys`), which Sulphur
decodes with its own keymap. A fake athanor-unlockd listens at the real
/run/athanor/unlockd.socket, asks for the password and answers SUCCESS for PASSWORD, a test
value, else PAM's text REFUSAL and FAILURE. There, after logind's Lock:

- Enter pressed five times in the empty field: no connection to the helper (LP8);
- a wrong password: PAM's text on the accessibility bus, and no unlock;
- the right one: `unlock_and_destroy`, no lock surface, and LockedHint false. Halfway through it
  the screen shrinks to 320 by 180 (sway's output, which Sulphur's window fills): the lock keeps
  running, its card gives up the time, and the characters typed and the focus stay.

The nested scene also runs LP6's chip, menu and status (#1504, PR 3). Sulphur has two layouts,
us and it, and cc-probe, as rig-cc-probe.service, reads the group throughout. NetworkManager and
UPower are system_fixtures.py's mocks on the fake logind's bus, with sentinels: an SSID, a VPN's
name, an access point's address and a time to empty. Once locked:

- no sentinel is on the accessibility bus or in the lock's journal, and the status names only
  the level and "Connected";
- Super+Alt+A, pressed on sway's keyboard, opens the menu; Tab to the large-text row and Space
  write 1.25 to `text-scaling-factor`, which gsettings reads back from dconf, written by the
  confined lock with no dconf warning in its journal, and still there after the unlock; Escape
  closes the menu and the field has the focus again;
- Tab to the chip and Space switch to group 1; the right password restores group 0;
- locked again by logind, Super+Space switches to group 1, and logind's Unlock restores group 0;
- unlocked, `gsettings set` writes dark and high contrast, and logind's Lock locks with a lock
  surface on each output; then, with dconf-service stopped by SIGSTOP before the Lock, the lock
  still reaches `locked`: the variant read at each lock (LP14, amended 2026-12-12) never waits
  on the service; and the lock's journal holds no dconf warning;
- a sleep that begins while the helper still checks the right password: its SUCCESS opens
  nothing, and after the sleep the password typed again unlocks (LP4);
- the mocks' logs hold no call that would change NetworkManager or UPower;
- locked, with the system bus away for longer than WatchdogSec: the right password and Enter reach
  no helper, a notice shows under the field, the text leaves the field before it is typed again
  59 s later, the same lock surface stays and WATCHDOG=1 keeps coming; at the return the notice is
  gone, LockedHint is set, an inhibitor is taken, and one Enter unlocks with the text typed last
  (LP10). The accessibility bus ends with the system bus, so the notice is compared in sway's
  pictures; its words are the lock's own tests'.

With RIG_LOCK_TIMING=<n> (`rig.sh lock-timing`) the headless scene runs only n cycles of logind's
Lock and Unlock and times each from the fake logind's Lock to the compositor's `locked`, on the
wall clock that also stamps the lock's trace; the times and their 95th percentile go to
/out/<tag>-timing.txt. Before each Lock it writes a key the lock never reads, so each read finds a
database dconf has just changed; with RIG_LOCK_TIMING_CHANGE=1 it alternates the variant instead,
so a build that reads the variant restyles at each lock.

With RIG_LOCK_MEMORY=<n> (`rig.sh lock-memory`, spike L5 of LP15) the headless scene runs n cycles of
Lock and Unlock in each of the four variants and reads, at rest and with every lock surface up, the
lock's PSS from /proc/<pid>/smaps_rollup and the memory.current of its cgroup, then the cgroup's
memory.peak and memory.stat: what `MemoryMax=` caps. With RIG_LOCK_MEMORY_ENFORCE=1 the cgroup takes
the unit's `MemoryMax=` and no swap before the cycles, and any OOM kill fails the scene; a cycle
that fails carries the cgroup's memory.events in its error, and in the JSON. The lock
is not dumpable (D42), so its smaps_rollup is refused to a reader without CAP_SYS_PTRACE;
`rig.sh lock-memory` grants that capability to its container alone, and enables the memory
controller for the lock's cgroup. PSS is compared with LP15's budgets (80 MB at rest; 120 MB
locked, on two outputs or fewer), and memory.peak with the PEAKS measured plus 15%; everything goes to
/out/<tag>-memory.json.
"""

import contextlib

import json
import math
import os
import re
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

import gi
from gi.repository import Gio, GLib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import system_fixtures
from atspi_check import collect, find_application, walk

LOCK = "/out/bin/athanor-lock"
IN_UNIT = "/repo/forge/test/shell/in-unit.sh"
SYSTEM_BUS = "/run/dbus/system_bus_socket"
SESSION = "/org/freedesktop/login1/session/c1"
NESTED = bool(os.environ.get("RIG_NESTED"))
# Nested, Sulphur has the one output of its window.
OUTPUTS = 1 if NESTED else int(os.environ.get("RIG_HEADLESS_OUTPUTS", "1"))
HELPER = Path("/run/athanor/unlockd.socket")
PASSWORD = "rigtest"
REFUSAL = "The account is locked due to 5 failed logins. (10 minutes left to unlock)"
# How long the scene keeps the bus away, in seconds: longer than the unit's WatchdogSec, and
# less than 30 s after the second Enter of locked_without_the_bus.
AWAY = 65
# The time a text that nobody submits has in the field (LP8).
TYPED = 120
# Where the nested scene, 1280 by 800, shows the card's notice: under the field.
NOTICE = "320x130+480+490"
MANAGER = "zwp_virtual_keyboard_manager_v1"
# Evdev codes of the us layout, which Sulphur's default keymap reads.
CODES = {
    **dict(zip("1234567890", range(2, 12))),
    **dict(zip("qwertyuiop", range(16, 26))),
    **dict(zip("asdfghjkl", range(30, 39))),
    **dict(zip("zxcvbnm", range(44, 51))),
    "\n": 28,
}
# The keymap sway is handed for the virtual keyboard; Sulphur reads only the codes.
KEYMAP = (
    b'xkb_keymap { xkb_keycodes { include "evdev" }; xkb_types { include "complete" }; '
    b'xkb_compat { include "complete" }; xkb_symbols { include "pc+us" }; };\0'
)
# The keys of the keyboard-only steps, as evdev codes.
TAB, SPACE, ESCAPE, LEFT_ALT, LEFT_META, LEFT_SHIFT = 15, 57, 1, 56, 125, 42
CC_PROBE = "/out/bin/cc-probe"
# What the status must never show (LP6): the lock reads the level and the manager's state only.
SENTINEL_SSID, SENTINEL_VPN, SENTINEL_ADDRESS = "SENTINEL-SSID", "SENTINEL-VPN", "00:11:22:33:44:99"
TIME_TO_EMPTY = 4321
SENTINELS = (SENTINEL_SSID, SENTINEL_VPN, SENTINEL_ADDRESS, str(TIME_TO_EMPTY))
# A sentinel anywhere, but the time to empty as a whole number: the trace's clock, such as
# [2243219.681], holds 4321 by chance.
SENTINEL = re.compile(
    "|".join(map(re.escape, SENTINELS[:-1])) + rf"|(?<!\d){TIME_TO_EMPTY}(?!\d)"
)
# A call that would change NetworkManager or UPower, as dbusmock logs its method's name.
CONTROL = re.compile(
    r"\b(RequestScan|ActivateConnection|AddAndActivateConnection|DeactivateConnection|Enable"
    r"|Set|RegisterAgent|Register|Sleep|Hibernate)\b"
)
TIMEOUT = 10
LOG = Path(f"/out/{os.environ.get('RIG_TAG', 'lock-e2e')}-check.log")
# The lock's trace, in wayland-rs's format.
GET = re.compile(
    r"-> ext_session_lock_v1@\d+\.get_lock_surface\(ext_session_lock_surface_v1@(\d+), "
    r"wl_surface@\d+, wl_output@(\d+)\)"
)
DESTROY = re.compile(r"-> ext_session_lock_surface_v1@(\d+)\.destroy\(\)")
UNLOCK = re.compile(r"-> ext_session_lock_v1@\d+\.unlock_and_destroy\(\)")
LOCKED = re.compile(r"<- ext_session_lock_v1@\d+\.locked\b")
# wayland-rs's stamp at the start of a trace line: the wall clock's microseconds modulo 2^32,
# printed as milliseconds and microseconds.
STAMP = re.compile(r"^\[\s*(\d+)\.(\d{3})\]")
WRAP = 2**32
TIMING = int(os.environ.get("RIG_LOCK_TIMING", "0"))
TIMING_CHANGE = os.environ.get("RIG_LOCK_TIMING_CHANGE") == "1"
MEMORY = int(os.environ.get("RIG_LOCK_MEMORY", "0"))
ENFORCE = os.environ.get("RIG_LOCK_MEMORY_ENFORCE") == "1"
# LP15's budgets of PSS in bytes, its MB being 10^6 bytes: resident with no surface, and locked
# on two outputs.
BUDGET_REST = 80 * 10**6
# The highest memory.peak measured on 2026-12-30, in MiB, by the number of 3840x2160 outputs: 15%
# over one is a growth, which the unit's MemoryMax= is too high to show (LP15).
PEAKS = {2: 136.8, 3: 246.5}
BUDGET_LOCKED = 120 * 10**6
# The lock's cgroup in the rig (in-unit.sh): what the unit's MemoryMax= caps.
CGROUP = Path("/sys/fs/cgroup/athanor-lock.service")
# The lock's unit in the tree, whose MemoryMax= the measured memory.peak must stay under.
UNIT = Path("/repo/forge/specs/athanor-lock/athanor-lock-1.0.0/data/athanor-lock.service")
# A key of the session's schemas the lock never reads.
UNREAD = ("org.gnome.desktop.interface", "cursor-size")
# The two keys of each variant, as Settings writes them (athanor-style's variant_keys).
SCHEME = ("org.gnome.desktop.interface", "color-scheme")
CONTRAST = ("org.gnome.desktop.a11y.interface", "high-contrast")
VARIANT_KEYS = {
    "light": ("default", "false"),
    "dark": ("prefer-dark", "false"),
    "hc-light": ("default", "true"),
    "hc-dark": ("prefer-dark", "true"),
}

NODE = Gio.DBusNodeInfo.new_for_xml("""
<node>
  <interface name="org.freedesktop.login1.Manager">
    <method name="Inhibit">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="h" direction="out"/>
    </method>
    <signal name="PrepareForSleep"><arg type="b"/></signal>
    <property name="PreparingForSleep" type="b" access="read"/>
  </interface>
  <interface name="org.freedesktop.login1.User">
    <property name="Display" type="(so)" access="read"/>
  </interface>
  <interface name="org.freedesktop.login1.Session">
    <property name="Type" type="s" access="read"/>
    <property name="User" type="(uo)" access="read"/>
    <property name="LockedHint" type="b" access="read"/>
    <method name="SetLockedHint"><arg type="b" direction="in"/></method>
    <signal name="Lock"/>
    <signal name="Unlock"/>
  </interface>
</node>
""")


def note(text):
    print(text, flush=True)
    with LOG.open("a", encoding="utf-8") as log:
        log.write(text + "\n")


def fail(text):
    raise SystemExit(f"lock_e2e: {text}")


def until(what, done, seconds=TIMEOUT):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if done():
            return
        time.sleep(0.1)
    fail(what)


class Logind:
    """The fake logind, served from a thread of its own on its own main context."""

    def __init__(self, hint=False):
        self.hint = hint
        self.preparing = False
        self.calls = []
        self.inhibitors = []
        ready = threading.Event()
        threading.Thread(target=self.serve, args=(ready,), daemon=True).start()
        if not ready.wait(TIMEOUT):
            fail("the fake logind did not start")

    def serve(self, ready):
        context = GLib.MainContext.new()
        context.push_thread_default()
        self.bus = Gio.DBusConnection.new_for_address_sync(
            f"unix:path={SYSTEM_BUS}",
            Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
            | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None,
            None,
        )
        uid = os.getuid()
        properties = {
            "Display": GLib.Variant("(so)", ("c1", SESSION)),
            "Type": GLib.Variant("s", "wayland"),
            "User": GLib.Variant("(uo)", (uid, f"/org/freedesktop/login1/user/_{uid}")),
        }

        def get(_connection, _sender, _path, _interface, name):
            if name == "LockedHint":
                return GLib.Variant("b", self.hint)
            if name == "PreparingForSleep":
                return GLib.Variant("b", self.preparing)
            return properties[name]

        def call(
            _connection, _sender, _path, _interface, method, parameters, invocation
        ):
            self.calls.append((method, parameters.unpack()))
            if method == "SetLockedHint":
                (self.hint,) = parameters.unpack()
                invocation.return_value(None)
            elif method == "Inhibit" and self.preparing:
                invocation.return_dbus_error(
                    "org.freedesktop.login1.OperationInProgress",
                    "The operation inhibition has been requested for is already running",
                )
            elif method == "Inhibit":
                kept, given = os.pipe()
                self.inhibitors.append(kept)
                fds = Gio.UnixFDList.new_from_array([given])
                invocation.return_value_with_unix_fd_list(
                    GLib.Variant("(h)", (0,)), fds
                )

        for path, interface in (
            ("/org/freedesktop/login1", "org.freedesktop.login1.Manager"),
            ("/org/freedesktop/login1/user/self", "org.freedesktop.login1.User"),
            (SESSION, "org.freedesktop.login1.Session"),
        ):
            self.bus.register_object(
                path, NODE.lookup_interface(interface), call, get, None
            )
        (owned,) = self.bus.call_sync(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            GLib.Variant("(su)", ("org.freedesktop.login1", 4)),
            GLib.VariantType("(u)"),
            Gio.DBusCallFlags.NONE,
            -1,
            None,
        ).unpack()
        if owned != 1:
            return
        ready.set()
        GLib.MainLoop.new(context, False).run()

    def lock(self):
        self.bus.emit_signal(
            None, SESSION, "org.freedesktop.login1.Session", "Lock", None
        )

    def unlock(self):
        self.bus.emit_signal(
            None, SESSION, "org.freedesktop.login1.Session", "Unlock", None
        )

    def prepare_for_sleep(self, start):
        """A sleep begins, or is over."""
        self.preparing = start
        self.bus.emit_signal(
            None,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            GLib.Variant("(b)", (start,)),
        )

    def called(self, method):
        return [arguments for name, arguments in list(self.calls) if name == method]


def running(*words):
    """The processes whose command line holds each of `words`."""
    found = []
    for proc in Path("/proc").iterdir():
        # A process can end between the listing and the read.
        with contextlib.suppress(OSError):
            if proc.name.isdigit():
                line = (proc / "cmdline").read_bytes().split(b"\0")
                if all(word.encode() in line for word in words):
                    found.append(int(proc.name))
    return found


class SystemBus:
    """session.sh's system bus and its fake systemd, which the scene ends and starts again. A
    fake logind on it goes with it."""

    DAEMON = [
        "dbus-daemon",
        "--config-file=/tmp/rig-system-bus.conf",
        "--nofork",
        f"--address=unix:path={SYSTEM_BUS}",
    ]
    SYSTEMD = ["/repo/forge/test/shell/fake_systemd.py", "--origin"]

    def close(self):
        pids = running(*self.DAEMON)
        if len(pids) != 1:
            fail(f"not one system bus to close: {pids}")
        for pid in pids + running(*self.SYSTEMD):
            os.kill(pid, signal.SIGTERM)
        until(
            "the system bus did not end",
            lambda: not running(*self.DAEMON) and not running(*self.SYSTEMD),
        )
        Path(SYSTEM_BUS).unlink(missing_ok=True)

    def open(self, hint):
        """The bus again, and on it the fake logind, returned, with its LockedHint."""
        tag = os.environ.get("RIG_TAG", "lock-e2e")
        with open(f"/out/{tag}-system-bus-again.log", "a") as log:
            subprocess.Popen(self.DAEMON, stdout=log, stderr=log)
            until("the system bus did not start again", Path(SYSTEM_BUS).exists)
            ready = Path("/tmp/rig-fake-systemd-again.ready")
            with ready.open("w") as out:
                subprocess.Popen(
                    [
                        "python3",
                        *self.SYSTEMD,
                        "/usr/share/athanor/sulphur/privileged-clients",
                        f"/out/{tag}-systemd-again.log",
                    ],
                    stdout=out,
                    stderr=log,
                )
        until(
            "the fake systemd did not start again", lambda: "ready" in ready.read_text()
        )
        return Logind(hint)


class Watchdog:
    """The user manager's side of WatchdogSec=60s: when each WATCHDOG=1 came."""

    SOCKET = "/tmp/lock-e2e-notify"
    ENV = {"NOTIFY_SOCKET": SOCKET, "WATCHDOG_USEC": "60000000"}

    def __init__(self):
        Path(self.SOCKET).unlink(missing_ok=True)
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
        self.socket.bind(self.SOCKET)
        self.pings = []
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            if b"WATCHDOG=1" in self.socket.recv(4096):
                self.pings.append(time.monotonic())


class Helper:
    """The fake athanor-unlockd: one transaction per connection, as `Accept=yes` runs it. It
    counts its `connections` and the `passwords` it read, and answers one while `answers` is
    set."""

    def __init__(self):
        HELPER.parent.mkdir(parents=True, exist_ok=True)
        HELPER.unlink(missing_ok=True)
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(str(HELPER))
        self.server.listen()
        self.connections = 0
        self.passwords = []
        self.answers = threading.Event()
        self.answers.set()
        self.verdicts = []
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            client, _ = self.server.accept()
            self.connections += 1
            with client, client.makefile("rwb", buffering=0) as stream:
                selector = stream.readline()
                if selector != b"athanor-lock\n":
                    self.verdicts.append(f"selector {selector!r}")
                    continue
                stream.write(b"PAM_PROMPT_ECHO_OFF Password: \n")
                self.passwords.append(stream.readline().decode().removesuffix("\n"))
                right = self.passwords[-1] == PASSWORD
                self.answers.wait()
                verdict = "SUCCESS" if right else "FAILURE"
                answer = "SUCCESS\n" if right else f"PAM_ERROR_MSG {REFUSAL}\nFAILURE\n"
                try:
                    stream.write(answer.encode())
                except BrokenPipeError:
                    verdict += ", to nobody"
                self.verdicts.append(verdict)


def message(obj, opcode, payload=b""):
    """One request in Wayland's wire format."""
    return struct.pack("=II", obj, (8 + len(payload)) << 16 | opcode) + payload


def string(text):
    data = text.encode() + b"\0"
    return struct.pack("=I", len(data)) + data + b"\0" * (-len(data) % 4)


def events(wire, done, found):
    """Reads events until wl_callback `done` is done, keeping the globals in `found`; fails
    on wl_display's error."""
    data = b""
    while True:
        while len(data) < 8 or len(data) < struct.unpack_from("=I", data, 4)[0] >> 16:
            chunk = wire.recv(4096)
            if not chunk:
                fail("sway closed the virtual keyboard's connection")
            data += chunk
        obj, word = struct.unpack_from("=II", data)
        body, data = data[8 : word >> 16], data[word >> 16 :]
        if obj == 1 and word & 0xFFFF == 0:
            fail(f"sway refused the virtual keyboard: {body!r}")
        if obj == 2 and word & 0xFFFF == 0:
            name, length = struct.unpack_from("=II", body)
            found[body[8 : 8 + length - 1].decode()] = name
        if obj == done and word & 0xFFFF == 0:
            return


class SwayKeyboard:
    """A virtual keyboard of sway's, open for a `with` block: sway hands its keys to the nested
    Sulphur's window, and releases a key still held when the block ends. Raw wire protocol, as
    the rig has no Wayland binding for Python, and wtype numbers its keys in a keymap of its own,
    which Sulphur's backend does not read."""

    def __enter__(self):
        self.wire = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            return self.open()
        except BaseException:
            self.wire.close()
            raise

    def open(self):
        """Binds the virtual keyboard and hands sway its keymap."""
        self.wire.connect(
            os.path.join(
                os.environ["XDG_RUNTIME_DIR"], os.environ["RIG_PARENT_DISPLAY"]
            )
        )
        # get_registry as 2, then sync as 3.
        self.wire.sendall(
            message(1, 1, struct.pack("=I", 2)) + message(1, 0, struct.pack("=I", 3))
        )
        found = {}
        events(self.wire, 3, found)
        seat, manager, self.keyboard = 4, 5, 6
        # The next new id, each round trip's callback.
        self.callback = 7
        self.wire.sendall(
            message(
                2,
                0,
                struct.pack("=I", found["wl_seat"])
                + string("wl_seat")
                + struct.pack("=II", 1, seat),
            )
            + message(
                2,
                0,
                struct.pack("=I", found[MANAGER])
                + string(MANAGER)
                + struct.pack("=II", 1, manager),
            )
            + message(manager, 0, struct.pack("=II", seat, self.keyboard))
        )
        keymap = os.memfd_create("keymap")
        try:
            os.write(keymap, KEYMAP)
            self.wire.sendmsg(
                [message(self.keyboard, 0, struct.pack("=II", 1, len(KEYMAP)))],
                [(socket.SOL_SOCKET, socket.SCM_RIGHTS, struct.pack("=i", keymap))],
            )
        finally:
            os.close(keymap)
        time.sleep(0.5)
        return self

    def send(self, *keys):
        """Each (evdev code, 1 pressed or 0 released) in order, then a round trip, so that sway
        has them all when it returns."""
        for code, state in keys:
            stamp = time.monotonic_ns() // 1_000_000 & 0xFFFFFFFF
            self.wire.sendall(
                message(self.keyboard, 1, struct.pack("=III", stamp, code, state))
            )
            time.sleep(0.05)
        self.wire.sendall(message(1, 0, struct.pack("=I", self.callback)))
        events(self.wire, self.callback, {})
        self.callback += 1

    def __exit__(self, *_):
        self.wire.close()


def type_keys(text, end="\n"):
    """Types `text`, then Return, on sway's virtual keyboard."""
    with SwayKeyboard() as keyboard:
        keyboard.send(*[(CODES[char], state) for char in text + end for state in (1, 0)])


def strokes(chords):
    """Presses each chord of evdev codes, in order, and releases it in reverse, on sway's
    virtual keyboard."""
    with SwayKeyboard() as keyboard:
        for chord in chords:
            keyboard.send(
                *[(code, 1) for code in chord], *[(code, 0) for code in reversed(chord)]
            )


def start_lock(trace, **more):
    with open(trace, "w") as out:
        stat = os.fstat(out.fileno())
        env = dict(
            os.environ,
            WAYLAND_DEBUG="1",
            JOURNAL_STREAM=f"{stat.st_dev}:{stat.st_ino}",
            **more,
        )
        return subprocess.Popen(
            [IN_UNIT, "athanor-lock.service", LOCK],
            env=env,
            stderr=out,
        )


def lines(trace):
    return Path(trace).read_text(errors="replace").splitlines()


def locks(trace):
    """How many times the compositor confirmed a lock."""
    return sum(bool(LOCKED.search(line)) for line in lines(trace))


def live(trace):
    """The lock surfaces created and not destroyed: {lock surface id: output id}. Wayland
    reuses the id of a destroyed object, so an id names its last surface."""
    seen = {}
    for line in lines(trace):
        if m := GET.search(line):
            seen[m[1]] = m[2]
        elif m := DESTROY.search(line):
            seen.pop(m[1], None)
    return seen


def unlocks(trace):
    """How many times the lock gave the session back."""
    return sum(bool(UNLOCK.search(line)) for line in lines(trace))


def gsettings(*args):
    return subprocess.run(
        ["gsettings", *args], capture_output=True, text=True, check=True
    ).stdout.strip()


def set_variant(variant):
    """`variant`'s two keys written as Settings writes them, and read back from dconf's
    database, where the lock reads them, before the caller's next Lock."""
    scheme, contrast = VARIANT_KEYS[variant]
    gsettings("set", *SCHEME, scheme)
    gsettings("set", *CONTRAST, contrast)
    until(
        f"dconf does not hold {variant}",
        lambda: (gsettings("get", *SCHEME), gsettings("get", *CONTRAST))
        == (f"'{scheme}'", contrast),
    )


@contextlib.contextmanager
def dconf_stopped():
    """dconf-service stopped by SIGSTOP, so a read that waited on it would never return; it
    continues when the block ends, however it ends."""
    pids = [
        int(proc.name)
        for proc in Path("/proc").iterdir()
        if proc.name.isdigit()
        and (proc / "comm").exists()
        and (proc / "comm").read_text().strip() == "dconf-service"
    ]
    if not pids:
        fail("no dconf-service runs to stop")
    for pid in pids:
        os.kill(pid, signal.SIGSTOP)
    note(f"dconf-service {pids} stopped")
    try:
        yield
    finally:
        for pid in pids:
            os.kill(pid, signal.SIGCONT)


def stamp():
    """Now, as wayland-rs stamps the lock's trace."""
    return time.time_ns() // 1000 % WRAP


def locked_stamps(trace):
    """The stamp of each `locked` in the trace, in microseconds modulo 2^32."""
    return [
        int(m[1]) * 1000 + int(m[2])
        for line in lines(trace)
        if LOCKED.search(line) and (m := STAMP.match(line))
    ]


def timing(logind, trace):
    """TIMING cycles of Lock and Unlock, each Lock timed to `locked`."""
    took = []
    for cycle in range(TIMING):
        if TIMING_CHANGE:
            # A build that reads the variant restyles at each lock.
            set_variant("dark" if cycle % 2 else "light")
        else:
            size = str(24 + cycle % 2)
            gsettings("set", *UNREAD, size)
            until("dconf does not hold the cursor size", lambda: gsettings("get", *UNREAD) == size)
        asked = stamp()
        logind.lock()
        until(f"cycle {cycle}: no locked", lambda: locks(trace) == cycle + 1)
        stamps = locked_stamps(trace)
        if len(stamps) != cycle + 1:
            fail(f"cycle {cycle}: a locked line without its stamp")
        took.append((stamps[cycle] - asked) % WRAP / 1000)
        until(f"cycle {cycle}: not one lock surface on each output", lambda: len(live(trace)) == OUTPUTS)
        logind.unlock()
        until(
            f"cycle {cycle}: logind's Unlock did not unlock",
            lambda: unlocks(trace) == cycle + 1 and not live(trace) and not logind.hint,
        )
        time.sleep(0.5)
    ranked = sorted(took)
    p95 = ranked[math.ceil(0.95 * len(ranked)) - 1]
    note(f"Lock to locked over {TIMING} cycles, ms: {', '.join(f'{t:.2f}' for t in took)}")
    note(f"95th percentile: {p95:.2f} ms")
    tag = os.environ.get("RIG_TAG", "lock-e2e")
    Path(f"/out/{tag}-timing.txt").write_text(
        json.dumps({"ms": took, "p95": p95}) + "\n", encoding="utf-8"
    )


def charged_mb(name):
    """A byte count of the lock's cgroup in MiB, memory.current or memory.peak, or None, with the
    reason noted, where the rig's cgroup tree gives the lock's cgroup no memory controller."""
    try:
        return int((CGROUP / name).read_text()) / 2**20
    except (OSError, ValueError) as error:
        note(f"no {name} in the lock's cgroup: {error}")
        return None


def pss_mb(pid):
    """The lock's PSS in MiB, from /proc/<pid>/smaps_rollup (readable only with CAP_SYS_PTRACE,
    as the lock is not dumpable: D42)."""
    try:
        rollup = Path(f"/proc/{pid}/smaps_rollup").read_text()
    except OSError as error:
        fail(f"no PSS for the lock: {error}")
    for line in rollup.splitlines():
        if line.startswith("Pss:"):
            return int(line.split()[1]) / 1024
    fail(f"/proc/{pid}/smaps_rollup has no Pss line")


def sample(pid):
    """The lock's memory now, in MiB: its PSS and its cgroup's charge."""
    return {"pss": pss_mb(pid), "charge": charged_mb("memory.current")}


def memory_max():
    """The MemoryMax= of the lock's unit in the tree, in bytes (systemd's K, M and G are powers
    of 1024)."""
    # Every MemoryMax= line counts: systemd applies the last, whatever its form.
    lines = re.findall(r"^MemoryMax=.*$", UNIT.read_text(), re.MULTILINE)
    if len(lines) != 1:
        fail(f"{UNIT} has {len(lines)} MemoryMax= lines, not one")
    found = re.fullmatch(r"MemoryMax=(\d+)([KMG]?)", lines[0])
    if found is None:
        fail(f"{UNIT}: {lines[0]!r} is not MemoryMax=<n>[K|M|G]")
    number, suffix = found.groups()
    return int(number) * 1024 ** " KMG".index(suffix or " ")


def most(samples, key):
    values = [entry[key] for entry in samples if entry[key] is not None]
    return f"{max(values):.1f} MiB" if values else "none"


def memory_events():
    """The counts of the lock's cgroup, oom_kill among them, or why they cannot be read."""
    try:
        return dict(line.split() for line in (CGROUP / "memory.events").read_text().splitlines())
    except OSError as error:
        return f"unreadable: {error}"


def write_memory(report):
    tag = os.environ.get("RIG_TAG", "lock-e2e")
    Path(f"/out/{tag}-memory.json").write_text(json.dumps(report) + "\n", encoding="utf-8")


def cycles(logind, trace, lock, rest, locked):
    """MEMORY cycles of Lock and Unlock in each variant, a sample added to `locked` and `rest`."""
    cycle = 0
    for variant in VARIANT_KEYS:
        set_variant(variant)
        locked[variant] = []
        for _ in range(MEMORY):
            logind.lock()
            until(f"cycle {cycle}: no locked", lambda: locks(trace) == cycle + 1)
            until(f"cycle {cycle}: not one lock surface on each output", lambda: len(live(trace)) == OUTPUTS)
            # The first frames are drawn and their buffers attached before the read.
            time.sleep(1)
            locked[variant].append(sample(lock.pid))
            logind.unlock()
            until(
                f"cycle {cycle}: logind's Unlock did not unlock",
                lambda: unlocks(trace) == cycle + 1 and not live(trace) and not logind.hint,
            )
            time.sleep(0.5)
            rest.append(sample(lock.pid))
            cycle += 1


def memory(logind, trace, lock):
    """MEMORY cycles of Lock and Unlock in each variant, the lock's PSS and cgroup charge read at
    rest and locked. It fails when PSS or memory.peak is missing, when PSS is over one of LP15's
    budgets, or when memory.peak is over the unit's MemoryMax= or over PEAKS plus 15%."""
    limit = memory_max()
    if ENFORCE:
        # No swap, so the limit cannot be met by paging the buffers out.
        (CGROUP / "memory.swap.max").write_text("0")
        (CGROUP / "memory.max").write_text(str(limit))
    rest = [sample(lock.pid)]
    locked = {}
    report = {
        "outputs": OUTPUTS,
        "scale": os.environ.get("RIG_SCALE"),
        "rest_mib": rest,
        "locked_mib": locked,
        "memory_max_mib": limit / 2**20,
    }
    try:
        cycles(logind, trace, lock, rest, locked)
    except SystemExit as error:
        if not ENFORCE:
            raise
        # An OOM kill shows only as a cycle that fails: the error carries the cgroup's counts.
        events = memory_events()
        note(f"{error}; memory.events: {events}")
        write_memory(report | {"events": events, "error": str(error)})
        raise SystemExit(f"{error}; memory.events: {events}") from error
    peak = charged_mb("memory.peak")
    stat = None
    if peak is not None:
        stat = dict(
            (key, int(value) / 2**20)
            for key, value in (line.split() for line in (CGROUP / "memory.stat").read_text().splitlines())
            if key in ("anon", "shmem", "file", "kernel")
        )
    rest_pss = max(entry["pss"] for entry in rest)
    locked_pss = max(entry["pss"] for values in locked.values() for entry in values)
    note(
        f"at rest: PSS {rest[0]['pss']:.1f} MiB at start, at most {rest_pss:.1f} MiB after the unlocks;"
        f" memory.current at most {most(rest, 'charge')}"
    )
    for variant, values in locked.items():
        note(
            f"locked, {variant}: PSS at most {most(values, 'pss')}, memory.current at most"
            f" {most(values, 'charge')} over {len(values)} cycles"
        )
    judged = f"of {BUDGET_LOCKED // 10**6} MB" if OUTPUTS <= 2 else f"on {OUTPUTS} outputs, not judged"
    note(
        f"PSS against LP15's budgets: {rest_pss * 2**20 / 10**6:.1f} MB at rest of {BUDGET_REST // 10**6} MB,"
        f" {locked_pss * 2**20 / 10**6:.1f} MB locked {judged}"
    )
    problems = []
    events = None
    if ENFORCE:
        events = memory_events()
        note(f"enforced MemoryMax=, no swap; memory.events: {events}")
        if not isinstance(events, dict) or events["oom_kill"] != "0":
            problems.append(f"an OOM kill under the unit's MemoryMax=, or no count: {events}")
    if peak is None:
        problems.append("the lock's cgroup has no memory.peak")
    else:
        note(f"memory.peak of the lock's cgroup: {peak:.1f} MiB; memory.stat at the end, MiB: {stat}")
        note(f"the unit's MemoryMax=: {limit / 2**20:.1f} MiB")
        if peak * 2**20 > limit:
            problems.append(f"memory.peak {peak:.1f} MiB is over the unit's MemoryMax= of {limit / 2**20:.1f} MiB")
        if OUTPUTS in PEAKS and peak > PEAKS[OUTPUTS] * 1.15:
            problems.append(
                f"memory.peak {peak:.1f} MiB is over the {PEAKS[OUTPUTS]} MiB measured on {OUTPUTS} outputs plus 15%"
            )
    for what, value, budget in (
        ("at rest", rest_pss, BUDGET_REST),
        # LP15 names two outputs for the locked budget: more are measured, not judged.
        (f"locked on {OUTPUTS} outputs", locked_pss, BUDGET_LOCKED if OUTPUTS <= 2 else math.inf),
    ):
        if value * 2**20 > budget:
            problems.append(f"over LP15's budget: PSS {value * 2**20 / 10**6:.1f} MB {what}, budget {budget // 10**6} MB")
    write_memory(report | {"peak_mib": peak, "stat_mib": stat, "events": events})
    for problem in problems:
        note(problem)
    if problems:
        fail("; ".join(problems))


def surfaces_on_every_output(lock, trace, step):
    until(
        f"{step}: not one lock surface on each of {OUTPUTS} outputs",
        lambda: lock.poll() is None and len(live(trace)) == OUTPUTS,
    )
    time.sleep(1)
    surfaces = live(trace)
    if (
        lock.poll() is not None
        or len(surfaces) != OUTPUTS
        or len(set(surfaces.values())) != OUTPUTS
    ):
        fail(f"{step}: lock surfaces {surfaces} for {OUTPUTS} outputs")


class Fixtures:
    """system_fixtures.py's NetworkManager and UPower on the fake logind's bus, each logging its
    calls, with the sentinels added (LP6, Status)."""

    def __init__(self):
        system_fixtures.SYSTEM_BUS = SYSTEM_BUS
        bus = system_fixtures.system_bus()
        tag = os.environ.get("RIG_TAG", "lock-e2e")
        self.logs = [Path(f"/out/{tag}-networkmanager.log"), Path(f"/out/{tag}-upower.log")]
        # No secret agent runs here, so the NetworkManager mock's log holds no secret.
        self.processes = [
            system_fixtures.networkmanager(bus, log=str(self.logs[0])),
            system_fixtures.upower(bus, str(self.logs[1])),
        ]

        def mock(method, signature, args):
            return system_fixtures.call(
                bus, system_fixtures.NM, system_fixtures.NM_MOCK_PATH, system_fixtures.MOCK,
                method, signature, args, "(s)",
            )[0]

        wlan = mock("AddWiFiDevice", "(ssi)", ("wlan1", "wlan1", 100))
        point = mock(
            "AddAccessPoint",
            "(ssssuuuyu)",
            (wlan, "sentinel", SENTINEL_SSID, SENTINEL_ADDRESS, 2, 2412, 54000, 90, 0x100),
        )
        held = mock("AddWiFiConnection", "(ssss)", (wlan, "sentinel", SENTINEL_SSID, "wpa-psk"))
        mock("AddActiveConnection", "(assssu)", ([wlan], held, point, "sentinel", 2))
        vpn = GLib.Variant(
            "(a{sa{sv}})",
            (
                {
                    "connection": {
                        "id": GLib.Variant("s", SENTINEL_VPN),
                        "type": GLib.Variant("s", "vpn"),
                        "uuid": GLib.Variant("s", "5e471ae1-0000-4000-8000-000000000001"),
                    },
                    "vpn": {
                        "service-type": GLib.Variant("s", "org.freedesktop.NetworkManager.openvpn")
                    },
                },
            ),
        )
        bus.call_sync(
            system_fixtures.NM, system_fixtures.NM_SETTINGS,
            "org.freedesktop.NetworkManager.Settings", "AddConnection",
            vpn, GLib.VariantType("(o)"), Gio.DBusCallFlags.NONE, 5000, None,
        )
        # Discharging at 72 %, with the sentinel's time to empty.
        system_fixtures.call(
            bus, system_fixtures.UPOWER, "/org/freedesktop/UPower", system_fixtures.MOCK,
            "SetupDisplayDevice", "(uuddddxxbsu)",
            (2, 2, 72.0, 36.0, 50.0, 10.0, TIME_TO_EMPTY, 0, True, "battery-good-symbolic", 1),
        )
        # The lock's calls are those logged from here on.
        self.start = [log.stat().st_size if log.exists() else 0 for log in self.logs]

    def control_calls(self):
        """The lines of the mocks' logs, since the lock started, that would change a service."""
        found = []
        for log, start in zip(self.logs, self.start):
            with log.open("rb") as text:
                text.seek(start)
                found += [
                    line
                    for line in text.read().decode(errors="replace").splitlines()
                    if CONTROL.search(line)
                ]
        return found

    def stop(self):
        for process in self.processes:
            process.terminate()
            process.wait(TIMEOUT)


class GroupProbe:
    """cc-probe as rig-cc-probe.service, which the rig's allow-list grants the keyboard group:
    the groups the compositor reports, in order, read throughout."""

    def __init__(self):
        self.groups = []
        self.lines = []
        # The snapshot gives the group at start, which no event announces.
        self.process = subprocess.Popen(
            [IN_UNIT, "rig-cc-probe.service", CC_PROBE, "snapshot", "watch", "600"],
            stdout=subprocess.PIPE,
            text=True,
        )
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            if line.startswith("{"):
                self.lines.append(line.strip())
                read = json.loads(line)
                group = (read.get("event") or read.get("snapshot") or {}).get("keyboard_group")
                if group is not None:
                    self.groups.append(group)

    def at(self, group, step):
        until(
            f"{step}: the probe never read group {group}, only {self.groups}: {self.lines[-3:]}",
            lambda: self.groups[-1:] == [group],
        )

    def stop(self):
        self.process.terminate()
        self.process.wait(TIMEOUT)


def lock_app():
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    app = find_application(Atspi, "athanor-lock")
    if app is None:
        fail("athanor-lock is not on the accessibility bus")
    return Atspi, app


def texts(app, Atspi):
    """Every name and description the lock shows on the accessibility bus."""
    found = []
    for node in collect(app, lambda node: True):
        found += [node.get_name() or "", node.get_description() or ""]
    return found


def status_and_privacy(app, Atspi, trace):
    """LP6, Status: the level and "Connected", and no sentinel anywhere the lock writes."""
    until(
        "the status does not show the battery's level and Connected",
        lambda: {"Battery 72%", "Connected"} <= set(texts(app, Atspi)),
    )
    shown = [text for text in texts(app, Atspi) if SENTINEL.search(text)]
    logged = [line for line in lines(trace) if SENTINEL.search(line)]
    if shown or logged:
        fail(f"a sentinel reached the screen {shown} or the journal {logged}")
    note("the status: Battery 72% and Connected, and no SSID, VPN, address or time left")


def field_focused(app, Atspi):
    return collect(
        app,
        lambda node: (
            node.get_role_name() == "password text"
            and node.get_state_set().contains(Atspi.StateType.FOCUSED)
        ),
    )


def large_text():
    """The large-text key as gsettings reads it from dconf, as the lock's process sees it."""
    return subprocess.run(
        ["gsettings", "get", "org.gnome.desktop.interface", "text-scaling-factor"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()


def menu(app, Atspi):
    """LP6, Accessibility: Super+Alt+A from sway's keyboard opens the menu, the large-text row
    writes its key, and Escape closes the menu."""

    def rows_showing():
        return [
            name
            for _, name, showing, _ in walk(app, Atspi)
            if showing
            and name in ("Screen reader", "Large text", "High contrast", "Magnifier")
        ]

    if rows_showing():
        fail("the menu is open before Super+Alt+A")
    strokes([[LEFT_META, LEFT_ALT, CODES["a"]]])
    until("Super+Alt+A did not open the menu", lambda: len(rows_showing()) == 4)
    if large_text() != "1.0":
        fail(f"large text is {large_text()} before the row is switched")
    strokes([[TAB], [SPACE]])
    until("the large-text row did not write 1.25 to dconf", lambda: large_text() == "1.25")
    note("Tab and Space on the large-text row: gsettings reads 1.25 from dconf")
    strokes([[ESCAPE]])
    until(
        "Escape did not close the menu and give the field the focus",
        lambda: not rows_showing() and field_focused(app, Atspi),
    )
    note("Super+Alt+A opened the menu, Escape closed it, the field has the focus")


def passwords(logind, lock, trace, helper):
    """The nested scene's steps, once locked: Enter in the empty field, a wrong password, then
    the right one."""
    type_keys("", end="\n" * 5)
    # The keys of the wrong password come after them: the one connection is its own. A lock that
    # checked the empty field would drop them for 2 s (LP6), so what the helper read tells.
    type_keys("nottheone")
    until("the helper did not answer the wrong password", lambda: helper.verdicts)
    if helper.passwords != ["nottheone"] or helper.connections != 1:
        fail(
            f"after five empty Enters and a wrong password: {helper.connections} connections "
            f"to the helper, which read {helper.passwords}"
        )
    note("Enter five times in the empty field: no connection to the helper")
    Atspi, app = lock_app()
    until(
        f"PAM's text {REFUSAL!r} is not shown",
        lambda: any(name == REFUSAL for _, name, _, _ in walk(app, Atspi)),
    )
    if any(UNLOCK.search(line) for line in lines(trace)) or not logind.hint:
        fail("a wrong password unlocked")
    note("a wrong password, typed through sway: PAM's text shown, still locked")

    # The field takes input again 2 s after the submission (LP6): keys before are dropped.
    def field_takes_input():
        return collect(
            app,
            lambda node: (
                node.get_role_name() == "password text"
                and node.get_state_set().contains(Atspi.StateType.SENSITIVE)
            ),
        )

    until("the field did not take input again after the refusal", field_takes_input)

    def length():
        fields = collect(app, lambda node: node.get_role_name() == "password text")
        return fields[0].get_character_count() if fields else None

    type_keys("leftalone", end="")
    until("the field did not take the text to leave in it", lambda: length() == 9)
    time.sleep(TYPED - 20)
    if length() != 9:
        fail(f"a text left in the field was gone, or cut, before {TYPED} s")
    time.sleep(25)
    if length() != 0:
        fail(f"a text left {TYPED} s in the field: it holds {length()} characters")
    type_keys("")
    time.sleep(2)
    if helper.connections != 1 or lock.poll() is not None or len(live(trace)) != OUTPUTS:
        fail(
            f"a text left {TYPED} s in the field: {helper.connections} connections to the "
            f"helper, which read {helper.passwords}, or the lock did not stay"
        )
    note(f"a text left {TYPED} s in the field: gone, and Enter submitted nothing")

    def time_showing():
        return any(
            showing and re.match(r"\d{1,2}:\d{2}", name)
            for _, name, showing, _ in walk(app, Atspi)
        )

    def screen(mode):
        subprocess.run(["swaymsg", "output", "HEADLESS-1", "mode", mode], check=True)

    if not time_showing():
        fail("the lock does not show the time before the screen shrinks")
    type_keys(PASSWORD[:3], end="")
    screen("320x180")
    until("the card did not give up the time on a small screen", lambda: not time_showing())
    if lock.poll() is not None or len(live(trace)) != OUTPUTS:
        fail("the lock did not survive a smaller screen")
    if not field_focused(app, Atspi):
        fail("the field lost the focus on a smaller screen")
    note("the screen shrunk to 320x180 halfway through the password: the card refitted")
    type_keys(PASSWORD[3:])
    until(
        "the helper did not answer the right password",
        lambda: len(helper.verdicts) == 2,
    )
    if helper.verdicts[-1] != "SUCCESS":
        fail(f"the helper answered {helper.verdicts}")
    until(
        "the right password: no unlock_and_destroy, or a lock surface left",
        lambda: (
            sum(bool(UNLOCK.search(line)) for line in lines(trace)) == 1
            and not live(trace)
        ),
    )
    until("the right password did not clear LockedHint", lambda: not logind.hint)
    time.sleep(1)
    if lock.poll() is not None:
        fail("the lock ended after the unlock")
    note(
        "the right password: unlock_and_destroy, the lock surfaces gone, LockedHint false"
    )
    screen("1280x800")


def sleep_during_authentication(logind, lock, trace, helper):
    """LP4: a sleep that begins while the helper checks the right password."""
    opened, taken = unlocks(trace), len(logind.inhibitors)
    asked, answered = len(helper.passwords), len(helper.verdicts)
    helper.answers.clear()
    try:
        type_keys(PASSWORD)
        until(
            "the helper did not read the password",
            lambda: len(helper.passwords) > asked,
        )
        logind.prepare_for_sleep(True)
        time.sleep(1)
    finally:
        helper.answers.set()
    until("the helper did not answer", lambda: len(helper.verdicts) > answered)
    if not helper.verdicts[-1].startswith("SUCCESS"):
        fail(f"the helper answered {helper.verdicts[-1]}")
    time.sleep(1)
    if unlocks(trace) != opened or not logind.hint or lock.poll() is not None:
        fail("a password given before the sleep unlocked, or the lock ended")
    logind.prepare_for_sleep(False)
    until(
        "the inhibitor was not taken again after the sleep",
        lambda: len(logind.inhibitors) > taken,
    )
    # The field takes input again 2 s after the submission (LP6): keys before are dropped.
    time.sleep(2)
    type_keys(PASSWORD)
    until(
        "the password typed after the sleep did not unlock",
        lambda: unlocks(trace) == opened + 1 and not live(trace) and not logind.hint,
    )
    note("a sleep during the check of the right password: still locked; typed again: unlocked")


def start_during_a_sleep(logind, trace):
    """LP4: a lock of its own that starts while logind prepares a sleep."""
    asked, taken = len(logind.called("Inhibit")), len(logind.inhibitors)
    logind.preparing = True
    lock = start_lock(trace)
    try:
        surfaces_on_every_output(lock, trace, "a start during a sleep")
        if locks(trace) != 1 or not logind.hint:
            fail("a start during a sleep: the lock surfaces, but not locked or no LockedHint")
        if len(logind.called("Inhibit")) == asked or len(logind.inhibitors) != taken:
            fail("the inhibitor was not refused during the sleep: the scene proves nothing")
        logind.prepare_for_sleep(False)
        until(
            "the inhibitor was not taken after the sleep",
            lambda: len(logind.inhibitors) > taken,
        )
        if lock.poll() is not None or unlocks(trace):
            fail("the end of the sleep ended the lock or unlocked it")
        note(
            "a start while logind prepares a sleep: locked at once on each output; "
            "the inhibitor, refused then, was taken after it"
        )
        logind.unlock()
        until("logind's Unlock did not unlock", lambda: unlocks(trace) == 1 and not live(trace))
    finally:
        lock.terminate()
        lock.wait(TIMEOUT)


def under_the_field(name):
    """What sway shows where the card has its notice, as pixels; the picture stays in /out."""
    png = f"/out/{os.environ['RIG_TAG']}-{name}.png"
    env = dict(os.environ, WAYLAND_DISPLAY=os.environ["RIG_PARENT_DISPLAY"])
    subprocess.run(["grim", png], env=env, check=True, timeout=TIMEOUT)
    return subprocess.run(
        ["magick", png, "-crop", NOTICE, "-depth", "8", "rgb:-"],
        capture_output=True,
        check=True,
        timeout=TIMEOUT,
    ).stdout


def locked_without_the_bus(logind, lock, trace, helper, watchdog):
    """LP10: a locked session, and the system bus away for longer than WatchdogSec."""
    held = locks(trace) + 1
    logind.lock()
    until("the Lock before the loss did not lock", lambda: locks(trace) == held)
    surfaces_on_every_output(lock, trace, "the Lock before the loss")
    surfaces, opened, asked = live(trace), unlocks(trace), helper.connections
    bare = under_the_field("before-the-loss")
    bus = SystemBus()
    closed = time.monotonic()
    bus.close()
    # The accessibility bus ends with the system bus, so what the helper reads after the return
    # says what the field held: the first text has left it before the second, or both arrive.
    for at in (1, 60):
        time.sleep(max(0, closed + at - time.monotonic()))
        type_keys(PASSWORD)
        time.sleep(1)
        shown = under_the_field(f"without-the-bus-{at}")
        # The first notice stays until the return, so only the first Enter proves it.
        if at == 1 and shown == bare:
            fail("an Enter without the bus shows no notice")
    time.sleep(max(0, closed + AWAY - time.monotonic()))
    if (
        lock.poll() is not None
        or live(trace) != surfaces
        or unlocks(trace) != opened
        or locks(trace) != held
    ):
        fail(f"{AWAY} s without the bus: the lock ended, or its surfaces changed")
    if helper.connections != asked:
        fail("an Enter without the bus reached the helper")
    logind = bus.open(True)
    until(
        "at the return, no LockedHint and no inhibitor",
        lambda: logind.called("SetLockedHint") == [(True,)] and logind.inhibitors,
    )
    pings = [at for at in watchdog.pings if at < time.monotonic()]
    gap = max(
        b - a
        for a, b in zip([closed, *pings], [*pings, time.monotonic()])
        if b > closed
    )
    if gap >= 60:
        fail(f"{gap:.0f} s without WATCHDOG=1: the manager would have ended the lock")
    if (
        unlocks(trace) != opened
        or live(trace) != surfaces
        or helper.connections != asked
    ):
        fail("the return of the bus unlocked, or submitted by itself")
    until(
        "the notice stays after the return",
        lambda: under_the_field("after-the-return") == bare,
    )
    type_keys("")
    until(
        "one Enter after the return did not unlock",
        lambda: unlocks(trace) == opened + 1 and not live(trace) and not logind.hint,
    )
    if helper.connections != asked + 1 or helper.passwords[-1] != PASSWORD:
        fail("the helper did not read the password of the second Enter alone")
    note(
        f"{AWAY} s without the bus: locked throughout, the right password refused without the "
        f"helper and with a notice that goes at the return, WATCHDOG=1 at most {gap:.0f} s apart; "
        "at the return one Enter unlocked"
    )


def outputs_without_the_bus(trace):
    """LP10 on every output, for an instant, for 3 s and for longer than WatchdogSec: the bus lost
    unlocked, whose return locks, then lost locked."""
    bus = SystemBus()
    logind = Logind()
    lock = start_lock(trace)
    try:
        until("the lock did not start", lambda: logind.inhibitors)
        for turn, away in enumerate((0, 3, AWAY), 1):
            bus.close()
            time.sleep(away)
            if lock.poll() is not None or locks(trace) != turn - 1:
                fail("the loss of the bus ended an unlocked lock, or locked")
            logind = bus.open(False)
            until("the return of the bus did not lock", lambda: locks(trace) == turn)
            surfaces_on_every_output(lock, trace, "the return of the bus")
            until("the return of the bus did not set LockedHint", lambda: logind.hint)
            note(
                f"the bus lost while unlocked, back after {away} s: its return locked "
                f"{OUTPUTS} outputs"
            )

            surfaces = live(trace)
            bus.close()
            time.sleep(away)
            logind = bus.open(True)
            until("no inhibitor at the second return", lambda: logind.inhibitors)
            if (
                lock.poll() is not None
                or live(trace) != surfaces
                or unlocks(trace) != turn - 1
            ):
                fail("the loss of the bus ended a held lock, or changed its surfaces")
            logind.unlock()
            until(
                "logind's Unlock after the return did not unlock",
                lambda: unlocks(trace) == turn and not live(trace) and not logind.hint,
            )
            note(
                f"the bus lost while locked, back after {away} s: {OUTPUTS} outputs covered "
                "throughout"
            )
    finally:
        lock.terminate()
        lock.wait(TIMEOUT)


def compositor_closed_without_the_bus(trace):
    """LP10: a compositor of the scene's own ends while the lock it holds waits for the bus."""

    def displays():
        return set(Path(os.environ["XDG_RUNTIME_DIR"]).glob("wayland-[0-9]"))

    bus = SystemBus()
    bus.close()
    logind = bus.open(False)
    others = displays()
    with open(f"/out/{os.environ['RIG_TAG']}-own-compositor.log", "w") as log:
        compositor = subprocess.Popen(
            ["/out/bin/athanor-sulphur", "--headless", "--output", "1280x800@1.0"],
            stdout=log,
            stderr=log,
        )
    lock = None
    try:
        until("the scene's own compositor did not start", lambda: displays() - others)
        (display,) = displays() - others
        lock = start_lock(trace, WAYLAND_DISPLAY=display.name)
        until("the lock did not start", lambda: logind.inhibitors)
        logind.lock()
        until("the Lock did not lock", lambda: locks(trace) == 1 and live(trace))
        bus.close()
        time.sleep(1)
        if lock.poll() is not None:
            fail("the loss of the bus ended the lock before its compositor closed")
        compositor.kill()
        ended = time.monotonic()
        # Sal's SESSION_STOP_GRACE is 30 s.
        until("the lock outlived its compositor", lambda: lock.poll() is not None, AWAY)
        after = time.monotonic() - ended
        if after < 25:
            fail(f"the lock ended {after:.0f} s after its compositor, before Sal's 30 s")
        if lock.returncode <= 0 or unlocks(trace):
            fail(
                f"without its compositor the lock exited {lock.returncode}, or unlocked"
            )
        note(
            f"the compositor killed without the bus: the lock failed {after:.0f} s later, "
            "and unlocked nothing"
        )
        bus.open(False)
    finally:
        compositor.kill()
        compositor.wait(TIMEOUT)
        if lock is not None and lock.poll() is None:
            lock.kill()
            lock.wait(TIMEOUT)


# Run as a separate process, a sibling of the lock rather than its ancestor, as an unconfined
# process of the same user would be: Yama's scope 1 lets an ancestor attach.
PROBE = r"""
import ctypes, errno, os, sys
pid = int(sys.argv[1])
try:
    open(f"/proc/{pid}/environ", "rb").read(1)
    environ = "read"
except PermissionError:
    environ = "refused"
libc = ctypes.CDLL(None, use_errno=True)
PTRACE_ATTACH, PTRACE_DETACH = 16, 17
if libc.ptrace(PTRACE_ATTACH, pid, None, None) == 0:
    os.waitpid(pid, 0)
    libc.ptrace(PTRACE_DETACH, pid, None, None)
    attach = "attached"
else:
    attach = errno.errorcode.get(ctypes.get_errno(), "error")
print(environ, attach)
"""


def probe(pid):
    """What a same-uid process that is not `pid`'s ancestor gets: (environ, attach)."""
    done = subprocess.run(
        [sys.executable, "-I", "-c", PROBE, str(pid)],
        capture_output=True,
        text=True,
        timeout=TIMEOUT,
        check=True,
    )
    environ, attach = done.stdout.split()
    return environ, attach


def not_attachable(lock):
    """D42 and D47 in process (#1558): the running lock is not dumpable and refuses an attach
    from a same-uid process that is not its ancestor. A dumpable control of the same uid shows
    that the probe can read what the lock refuses."""
    control = subprocess.Popen(["sleep", "60"])
    try:
        environ, _ = probe(control.pid)
    finally:
        control.kill()
        control.wait()
    if environ != "read":
        fail(
            f"the probe cannot read a dumpable control's environ ({environ}): it proves nothing"
        )
    environ, attach = probe(lock.pid)
    if environ != "refused" or attach != "EPERM":
        fail(
            f"a same-uid process reached the lock: environ {environ}, PTRACE_ATTACH {attach}"
        )
    note(
        "the lock is not dumpable: environ refused, PTRACE_ATTACH EPERM; a dumpable control's read"
    )


def cpu_at_rest(lock):
    """The lock's CPU time over 10 s while it shows its surfaces and nothing happens: under 1%,
    or a wake-up it arms again at every turn spins the loop."""
    ticks = os.sysconf("SC_CLK_TCK")

    def used():
        # utime and stime, fields 14 and 15 of stat, after the command's parenthesis.
        fields = Path(f"/proc/{lock.pid}/stat").read_text().rsplit(")", 1)[1].split()
        return int(fields[11]) + int(fields[12])

    before = used()
    time.sleep(10)
    share = (used() - before) / ticks / 10
    note(f"at rest: {share:.2%} of a CPU over 10 s")
    if share >= 0.01:
        fail(f"the lock at rest used {share:.2%} of a CPU")


def main():
    LOG.write_text("", encoding="utf-8")
    logind = Logind()
    helper = fixtures = groups = None
    if NESTED:
        fixtures = Fixtures()
        groups = GroupProbe()
        subprocess.run(
            [
                "busctl",
                "--user",
                "set-property",
                "org.a11y.Bus",
                "/org/a11y/bus",
                "org.a11y.Status",
                "IsEnabled",
                "b",
                "true",
            ],
            check=True,
        )
        helper = Helper()
    tag = os.environ.get("RIG_TAG", "lock-e2e")
    first, second = f"/out/{tag}-first.trace", f"/out/{tag}-second.trace"
    watchdog = Watchdog()
    lock = start_lock(first, **watchdog.ENV)
    try:
        until(
            "the lock did not take the sleep inhibitor at start",
            lambda: logind.called("Inhibit"),
        )
        if logind.called("SetLockedHint") or logind.hint or locks(first) or live(first):
            fail(f"a start with LockedHint false locked: {logind.calls}")
        note("the lock started: the sleep inhibitor, and no lock")
        if TIMING:
            return timing(logind, first)
        if MEMORY:
            return memory(logind, first, lock)

        logind.lock()
        until("logind's Lock did not set LockedHint", lambda: logind.hint)
        until("the compositor did not confirm the lock", lambda: locks(first) == 1)
        surfaces_on_every_output(lock, first, "Lock")
        note(
            f"logind's Lock: LockedHint true, locked, one lock surface on each of {OUTPUTS} outputs"
        )
        if helper is not None:
            groups.at(0, "Lock")
            Atspi, app = lock_app()
            status_and_privacy(app, Atspi, first)
            menu(app, Atspi)
            strokes([[TAB], [SPACE]])
            groups.at(1, "Tab to the chip and Space")
            note("the chip, reached by Tab and pressed with Space: group 1")
            strokes([[LEFT_SHIFT, TAB]])
            until("Shift+Tab did not give the field the focus back", lambda: field_focused(app, Atspi))
            passwords(logind, lock, first, helper)
            groups.at(0, "the right password")
            note("the right password restored group 0")
            if large_text() != "1.25":
                fail(f"large text is {large_text()} after the unlock")
            note("large text, switched at the lock, stays after the unlock")

            logind.lock()
            until("logind's second Lock did not lock", lambda: locks(first) == 2)
            surfaces_on_every_output(lock, first, "the second Lock")
            strokes([[LEFT_META, SPACE]])
            groups.at(1, "Super+Space")
            logind.unlock()
            until(
                "logind's Unlock after Super+Space did not unlock",
                lambda: sum(bool(UNLOCK.search(line)) for line in lines(first)) == 2
                and not live(first),
            )
            groups.at(0, "logind's Unlock")
            note("Super+Space on the lock: group 1; logind's Unlock restored group 0")
            set_variant("hc-dark")
            logind.lock()
            until("the Lock after gsettings set did not lock", lambda: locks(first) == 3)
            surfaces_on_every_output(lock, first, "the Lock after gsettings set")
            note("gsettings set dark and high contrast while unlocked: the next Lock locked")
            logind.unlock()
            until(
                "logind's third Unlock did not unlock",
                lambda: unlocks(first) == 3 and not live(first),
            )
            with dconf_stopped():
                logind.lock()
                until(
                    "with dconf-service stopped, the Lock did not reach locked",
                    lambda: locks(first) == 4,
                )
                surfaces_on_every_output(lock, first, "the Lock with dconf-service stopped")
            note("dconf-service stopped before the Lock: the lock still reached locked")
            logind.unlock()
            until(
                "logind's fourth Unlock did not unlock",
                lambda: unlocks(first) == 4 and not live(first),
            )
            logind.lock()
            until("logind's fifth Lock did not lock", lambda: locks(first) == 5)
            surfaces_on_every_output(lock, first, "the fifth Lock")
            sleep_during_authentication(logind, lock, first, helper)
            if calls := fixtures.control_calls():
                fail(f"the lock called NetworkManager or UPower to change them: {calls}")
            if any(SENTINEL.search(line) for line in lines(first)):
                fail("a sentinel reached the lock's journal")
            if warned := [line for line in lines(first) if "dconf" in line.lower()]:
                fail(f"dconf warned in the lock's journal: {warned}")
            note("NetworkManager and UPower: no call that changes them")
            locked_without_the_bus(logind, lock, first, helper, watchdog)
            return
        not_attachable(lock)
        cpu_at_rest(lock)

        os.kill(lock.pid, signal.SIGKILL)
        lock.wait()
        lock = start_lock(second)
        until(
            "the next instance did not lock at once from LockedHint",
            lambda: locks(second) == 1,
        )
        surfaces_on_every_output(lock, second, "the next instance")
        if not logind.hint:
            fail("LockedHint went false across kill -9")
        note(
            "kill -9 while locked: the next instance locked at once, one lock surface on each output"
        )

        logind.unlock()
        until(
            "logind's Unlock: no unlock_and_destroy, or a lock surface left",
            lambda: (
                sum(bool(UNLOCK.search(line)) for line in lines(second)) == 1
                and not live(second)
            ),
        )
        until("logind's Unlock did not clear LockedHint", lambda: not logind.hint)
        time.sleep(1)
        if lock.poll() is not None:
            fail("the lock ended after the unlock")
        if "<5>athanor-lock: logind's Unlock for the session" not in lines(second):
            fail("logind's Unlock did not log its journal priority prefix")
        note(
            "logind's Unlock: unlock_and_destroy, the lock surfaces gone, LockedHint false"
        )

        lock.terminate()
        lock.wait(TIMEOUT)
        start_during_a_sleep(logind, f"/out/{tag}-third.trace")
        # Two fake loginds cannot share the bus.
        logind.bus.close_sync(None)
        outputs_without_the_bus(f"/out/{tag}-fourth.trace")
        compositor_closed_without_the_bus(f"/out/{tag}-fifth.trace")
    finally:
        lock.terminate()
        lock.wait(TIMEOUT)
        for running in (groups, fixtures):
            if running is not None:
                running.stop()


if __name__ == "__main__":
    sys.exit(main())
