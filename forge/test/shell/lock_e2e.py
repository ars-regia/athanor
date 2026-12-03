#!/usr/bin/python3
"""lock_e2e.py - athanor-lock under athanor-sulphur (doc_lock_and_prompts.md, LP3, LP8, LP10;
LP18 step 2). Run by `rig.sh lock-e2e` as RIG_HOLD of a scene with two headless outputs, under
RIG_COMPOSITOR=athanor.

The lock talks to the real path, never overridden: a fake logind owns org.freedesktop.login1 on
the dbus-daemon session.sh runs at /run/dbus/system_bus_socket. It names its session the user's
Display, a Wayland session of this uid; it keeps LockedHint as SetLockedHint sets it, answers
Inhibit with a pipe's end, and emits Lock and Unlock when this script asks.

The lock runs as athanor-lock.service from /usr/bin/athanor-lock (in-unit.sh), so the
compositor grants it the session lock by the shipped allow-list line. Its WAYLAND_DEBUG trace
must show, in order:

- at start, with LockedHint false: the sleep inhibitor, and no lock;
- after logind's Lock: LockedHint true, the compositor's `locked`, and one live lock surface on
  each output;
- after `kill -9` while locked: a new instance locks at once from LockedHint, with one lock
  surface on each output;
- after logind's Unlock: `unlock_and_destroy`, no lock surface, LockedHint false, and the lock
  still running.

No password is typed: Sulphur delivers no virtual or injected key while the session is locked
(athanor-sulphur's lock.rs, `drops_key`), and the headless backend has no physical keyboard.
The field's refusal and success paths are covered by `cargo test -p athanor-lock` (screen.rs)
against a helper on a real socket.
"""

import os
import re
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

from gi.repository import Gio, GLib

LOCK = "/out/bin/athanor-lock"
IN_UNIT = "/repo/forge/test/shell/in-unit.sh"
SYSTEM_BUS = "/run/dbus/system_bus_socket"
SESSION = "/org/freedesktop/login1/session/c1"
OUTPUTS = int(os.environ.get("RIG_HEADLESS_OUTPUTS", "1"))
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


def start_lock(trace):
    with open(trace, "w") as out:
        return subprocess.Popen(
            [IN_UNIT, "athanor-lock.service", LOCK],
            env=dict(os.environ, WAYLAND_DEBUG="1"),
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


def main():
    LOG.write_text("", encoding="utf-8")
    logind = Logind()
    first, second = "/out/lock-e2e-first.trace", "/out/lock-e2e-second.trace"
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
        note(
            "logind's Unlock: unlock_and_destroy, the lock surfaces gone, LockedHint false"
        )
    finally:
        lock.terminate()
        lock.wait(TIMEOUT)


if __name__ == "__main__":
    sys.exit(main())
