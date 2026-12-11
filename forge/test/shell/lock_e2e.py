#!/usr/bin/python3
"""lock_e2e.py - athanor-lock under athanor-sulphur (doc_lock_and_prompts.md, LP3, LP6, LP8,
LP10; LP18 step 2). Run by `rig.sh lock-e2e` as RIG_HOLD of two scenes under
RIG_COMPOSITOR=athanor: Sulphur on two headless outputs, then, with RIG_NESTED=1, Sulphur nested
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
  still running.

Sulphur delivers no virtual or injected key while the session is locked (athanor-sulphur's
lock.rs, `drops_key`), and the headless backend has no physical keyboard. So the password steps
run in the nested scene, where Sulphur reads sway's keys from its winit backend as physical: a
virtual keyboard on sway types evdev codes of the us layout (`type_keys`), which Sulphur
decodes with its own keymap. A fake athanor-unlockd listens at the real
/run/athanor/unlockd.socket, asks for the password and answers SUCCESS for PASSWORD, a test
value, else PAM's text REFUSAL and FAILURE. There, after logind's Lock:

- a wrong password: PAM's text on the accessibility bus, and no unlock;
- the right one: `unlock_and_destroy`, no lock surface, and LockedHint false.
"""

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

NODE = Gio.DBusNodeInfo.new_for_xml("""
<node>
  <interface name="org.freedesktop.login1.Manager">
    <method name="Inhibit">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="h" direction="out"/>
    </method>
    <signal name="PrepareForSleep"><arg type="b"/></signal>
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

    def __init__(self):
        self.hint = False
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
            return properties[name]

        def call(
            _connection, _sender, _path, _interface, method, parameters, invocation
        ):
            self.calls.append((method, parameters.unpack()))
            if method == "SetLockedHint":
                (self.hint,) = parameters.unpack()
                invocation.return_value(None)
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

    def called(self, method):
        return [arguments for name, arguments in list(self.calls) if name == method]


class Helper:
    """The fake athanor-unlockd: one transaction per connection, as `Accept=yes` runs it."""

    def __init__(self):
        HELPER.parent.mkdir(parents=True, exist_ok=True)
        HELPER.unlink(missing_ok=True)
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(str(HELPER))
        self.server.listen()
        self.verdicts = []
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            client, _ = self.server.accept()
            with client, client.makefile("rwb", buffering=0) as stream:
                selector = stream.readline()
                if selector != b"athanor-lock\n":
                    self.verdicts.append(f"selector {selector!r}")
                    continue
                stream.write(b"PAM_PROMPT_ECHO_OFF Password: \n")
                if stream.readline() == PASSWORD.encode() + b"\n":
                    stream.write(b"SUCCESS\n")
                    self.verdicts.append("SUCCESS")
                else:
                    stream.write(f"PAM_ERROR_MSG {REFUSAL}\nFAILURE\n".encode())
                    self.verdicts.append("FAILURE")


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


def type_keys(text):
    """Types `text`, then Return, on sway's virtual keyboard."""
    with SwayKeyboard() as keyboard:
        keyboard.send(*[(CODES[char], state) for char in text + "\n" for state in (1, 0)])


def start_lock(trace):
    with open(trace, "w") as out:
        stat = os.fstat(out.fileno())
        env = dict(
            os.environ,
            WAYLAND_DEBUG="1",
            JOURNAL_STREAM=f"{stat.st_dev}:{stat.st_ino}",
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


def passwords(logind, lock, trace, helper):
    """The nested scene's steps, once locked: a wrong password, then the right one."""
    type_keys("nottheone")
    until("the helper did not answer the wrong password", lambda: helper.verdicts)
    if helper.verdicts != ["FAILURE"]:
        fail(f"the helper answered {helper.verdicts}")
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    app = find_application(Atspi, "athanor-lock")
    if app is None:
        fail("athanor-lock is not on the accessibility bus")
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

    type_keys(PASSWORD)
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
    helper = None
    if NESTED:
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
    lock = start_lock(first)
    try:
        until(
            "the lock did not take the sleep inhibitor at start",
            lambda: logind.called("Inhibit"),
        )
        if logind.called("SetLockedHint") or logind.hint or locks(first) or live(first):
            fail(f"a start with LockedHint false locked: {logind.calls}")
        note("the lock started: the sleep inhibitor, and no lock")

        logind.lock()
        until("logind's Lock did not set LockedHint", lambda: logind.hint)
        until("the compositor did not confirm the lock", lambda: locks(first) == 1)
        surfaces_on_every_output(lock, first, "Lock")
        note(
            f"logind's Lock: LockedHint true, locked, one lock surface on each of {OUTPUTS} outputs"
        )
        if helper is not None:
            passwords(logind, lock, first, helper)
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
    finally:
        lock.terminate()
        lock.wait(TIMEOUT)


if __name__ == "__main__":
    sys.exit(main())
