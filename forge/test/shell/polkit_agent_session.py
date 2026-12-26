#!/usr/bin/python3
"""polkit_agent_session.py - athanor-polkit-agent in the rig with one request shown
(doc_lock_and_prompts.md, LP11; LP18 step 5). The scene's client of `rig.sh surface
polkit-agent`, `rig.sh atspi polkit-agent` and `rig.sh orca polkit-agent`;
polkit_agent_e2e.py uses its parts.

The agent talks to the real paths, never overridden. On the dbus-daemon that session.sh runs at
/run/dbus/system_bus_socket, one connection owns org.freedesktop.login1, a Wayland session of
this uid whose LockedHint is false until `lock` changes it, and org.freedesktop.PolicyKit1, whose Authority accepts the
agent's registration and then calls the agent's BeginAuthentication, as polkitd does; from
`ask` on it owns org.freedesktop.NetworkManager too, takes the agent's registration there and
calls its GetSecrets. A fake of polkit's helper listens at /run/polkit/agent-helper.socket: it reads the user and the cookie,
asks for a password, after its `preface` when one is set, and answers SUCCESS for PASSWORD, a
test value; FAILURE after PAM's information LOCKOUT alone, as pam_faillock reports a lockout,
for LOCKED; FAILURE alone for QUIET; else FAILURE after PAM's error REFUSAL.

The agent runs as athanor-polkit-agent.service from /usr/bin/athanor-polkit-agent (in-unit.sh),
so the compositor grants it the overlay layer by the shipped allow-list line. The request is
pkexec's for /usr/bin/true, with the `program` and `command_line` details pkexec sets, for the
rig's user (uid 1000, which rig.sh's with_account names "rig") or root: two identities, so the dialog shows its drop-down.
The script then waits on the agent, and ends with it.
"""

import os
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

from gi.repository import Gio, GLib

AGENT = "/out/bin/athanor-polkit-agent"
IN_UNIT = "/repo/forge/test/shell/in-unit.sh"
UNIT = "athanor-polkit-agent.service"
SYSTEM_BUS = "/run/dbus/system_bus_socket"
SESSION = "/org/freedesktop/login1/session/c1"
AUTHORITY = "/org/freedesktop/PolicyKit1/Authority"
AGENT_PATH = "/org/athanor/PolkitAgent"
AGENT_INTERFACE = "org.freedesktop.PolicyKit1.AuthenticationAgent"
NM = "org.freedesktop.NetworkManager"
SECURITY = "802-11-wireless-security"
HELPER = Path("/run/polkit/agent-helper.socket")
PASSWORD = "rigtest"
REFUSAL = "Authentication failure"
LOCKED = "lockedout"
LOCKOUT = "The account is locked due to 3 failed logins."
QUIET = "quietly"
TIMED_OUT = "Verification timed out"
TIMEOUT = 20
ACTION = "org.freedesktop.policykit.exec"
MESSAGE = "Authentication is needed to run `/usr/bin/true' as the super user"
# The details pkexec passes to polkitd, which hands them to the agent (LP11, amended 2026-12-08).
PKEXEC = {"program": "/usr/bin/true", "command_line": "/usr/bin/true"}

NODE = Gio.DBusNodeInfo.new_for_xml("""
<node>
  <interface name="org.freedesktop.login1.User">
    <property name="Display" type="(so)" access="read"/>
  </interface>
  <interface name="org.freedesktop.login1.Session">
    <property name="Id" type="s" access="read"/>
    <property name="Type" type="s" access="read"/>
    <property name="User" type="(uo)" access="read"/>
    <property name="LockedHint" type="b" access="read"/>
  </interface>
  <interface name="org.freedesktop.PolicyKit1.Authority">
    <method name="RegisterAuthenticationAgentWithOptions">
      <arg type="(sa{sv})" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
    </method>
    <method name="UnregisterAuthenticationAgent">
      <arg type="(sa{sv})" direction="in"/><arg type="s" direction="in"/>
    </method>
  </interface>
  <interface name="org.freedesktop.NetworkManager.AgentManager">
    <method name="RegisterWithCapabilities">
      <arg type="s" direction="in"/><arg type="u" direction="in"/>
    </method>
  </interface>
</node>
""")


def fail(text):
    raise SystemExit(f"polkit-agent: {text}")


def until(what, done, seconds=TIMEOUT):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if done():
            return
        time.sleep(0.1)
    fail(what)


class System:
    """The fake logind and the fake polkitd, served from a thread of its own on its own main
    context. `hold` delays the answer to a registration by that many seconds."""

    def __init__(self, hold=0):
        self.hold = hold
        # The sender of each registration, recorded as the call arrives, answered or not.
        self.registration_calls = []
        # (time of the call, time of the answer, sender, locale, object path)
        self.registrations = []
        self.unregistrations = []
        # The agents registered with NetworkManager, by their unique names.
        self.network_agents = []
        # cookie -> None while in flight, then "ok", the reply's values or the error's name
        self.results = {}
        ready = threading.Event()
        threading.Thread(target=self.serve, args=(ready,), daemon=True).start()
        if not ready.wait(TIMEOUT):
            fail("the fake logind and polkitd did not start")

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
        self.properties = {
            "Display": GLib.Variant("(so)", ("c1", SESSION)),
            "Id": GLib.Variant("s", "c1"),
            "Type": GLib.Variant("s", "wayland"),
            "User": GLib.Variant("(uo)", (uid, f"/org/freedesktop/login1/user/_{uid}")),
            "LockedHint": GLib.Variant("b", False),
        }

        def get(_connection, _sender, _path, _interface, name):
            return self.properties[name]

        def call(
            _connection, sender, _path, _interface, method, parameters, invocation
        ):
            if method == "UnregisterAuthenticationAgent":
                self.unregistrations.append(sender)
                invocation.return_value(None)
                return
            if method == "RegisterWithCapabilities":
                self.network_agents.append(sender)
                invocation.return_value(None)
                return
            _subject, locale, path, _options = parameters.unpack()
            called = time.monotonic()
            self.registration_calls.append(sender)

            def answer():
                self.registrations.append(
                    (called, time.monotonic(), sender, locale, path)
                )
                invocation.return_value(None)
                return GLib.SOURCE_REMOVE

            if self.hold:
                source = GLib.timeout_source_new(int(self.hold * 1000))
                source.set_callback(answer)
                source.attach(context)
            else:
                answer()

        for path, interface in (
            ("/org/freedesktop/login1/user/self", "org.freedesktop.login1.User"),
            (SESSION, "org.freedesktop.login1.Session"),
            (AUTHORITY, "org.freedesktop.PolicyKit1.Authority"),
            ("/org/freedesktop/NetworkManager/AgentManager", f"{NM}.AgentManager"),
        ):
            self.bus.register_object(
                path, NODE.lookup_interface(interface), call, get, None
            )
        for name in ("org.freedesktop.login1", "org.freedesktop.PolicyKit1"):
            if not self.own(name):
                return
        ready.set()
        GLib.MainLoop.new(context, False).run()

    def own(self, name):
        (owned,) = self.bus.call_sync(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            GLib.Variant("(su)", (name, 4)),
            GLib.VariantType("(u)"),
            Gio.DBusCallFlags.NONE,
            -1,
            None,
        ).unpack()
        return owned == 1

    def lock(self, locked):
        """logind's LockedHint becomes `locked`, with its PropertiesChanged."""
        hint = GLib.Variant("b", locked)
        self.properties["LockedHint"] = hint
        self.bus.emit_signal(
            None,
            SESSION,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            GLib.Variant(
                "(sa{sv}as)",
                ("org.freedesktop.login1.Session", {"LockedHint": hint}, []),
            ),
        )

    def registered(self, count=1):
        """Waits for the `count`th accepted registration; returns its agent's unique name."""
        until(
            f"the agent did not register with polkitd (registration {count})",
            lambda: len(self.registrations) >= count,
        )
        return self.registrations[count - 1][2]

    def begin(self, agent, cookie, details, identities):
        """polkitd's BeginAuthentication to `agent`, in flight in a thread of its own;
        `identities` are uids."""
        arguments = GLib.Variant(
            "(sssa{ss}sa(sa{sv}))",
            (
                ACTION,
                MESSAGE,
                "",
                details,
                cookie,
                [("unix-user", {"uid": GLib.Variant("u", uid)}) for uid in identities],
            ),
        )
        method = (AGENT_PATH, AGENT_INTERFACE, "BeginAuthentication")
        self.call(cookie, agent, method, arguments)

    def ask(self, agent, cookie, network):
        """NetworkManager's GetSecrets to `agent` for the WPA password of `network`, in flight
        under `cookie`, once the agent has registered with the name's new owner."""
        if not self.own(NM):
            fail("the fake NetworkManager could not own its name")
        until(
            "the agent did not register with NetworkManager",
            lambda: agent in self.network_agents,
        )
        settings = {
            "connection": {"id": GLib.Variant("s", network)},
            "802-11-wireless": {"ssid": GLib.Variant("ay", network.encode())},
            SECURITY: {"key-mgmt": GLib.Variant("s", "wpa-psk")},
        }
        path = "/org/freedesktop/NetworkManager/Settings/1"
        # ALLOW_INTERACTION
        arguments = GLib.Variant("(a{sa{sv}}osasu)", (settings, path, SECURITY, [], 1))
        method = (
            "/org/freedesktop/NetworkManager/SecretAgent",
            f"{NM}.SecretAgent",
            "GetSecrets",
        )
        self.call(cookie, agent, method, arguments)

    def call(self, cookie, agent, method, arguments):
        """Calls `method`, its path, interface and name, in a thread of its own."""
        self.results[cookie] = None

        def run():
            try:
                reply = self.bus.call_sync(
                    agent,
                    *method,
                    arguments,
                    None,
                    Gio.DBusCallFlags.NONE,
                    GLib.MAXINT32,
                    None,
                )
                self.results[cookie] = reply.unpack() or "ok"
            except GLib.Error as error:
                self.results[cookie] = (
                    Gio.DBusError.get_remote_error(error) or error.message
                )

        threading.Thread(target=run, daemon=True).start()

    def answered(self, cookie, seconds=TIMEOUT):
        until(
            f"the agent did not answer the request {cookie}",
            lambda: self.results.get(cookie),
            seconds,
        )
        return self.results[cookie]


class Helper:
    """The fake of polkit's helper: one attempt per connection, as its socket unit runs it."""

    def __init__(self):
        HELPER.parent.mkdir(parents=True, exist_ok=True)
        HELPER.unlink(missing_ok=True)
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(str(HELPER))
        self.server.listen()
        # (user, cookie) of each attempt, and its verdict: SUCCESS, FAILURE or closed
        self.attempts = []
        self.verdicts = []
        # What PAM says before the password prompt, as pam_fprintd's end does: bytes, or none.
        self.preface = b""
        # Set by the test, an attempt waits on it before PAM speaks: none, or a threading.Event.
        self.hold = None
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            client, _ = self.server.accept()
            threading.Thread(target=self.attempt, args=(client,), daemon=True).start()

    def attempt(self, client):
        with client, client.makefile("rwb", buffering=0) as stream:
            user = stream.readline().rstrip(b"\n").decode(errors="replace")
            cookie = stream.readline().rstrip(b"\n").decode(errors="replace")
            self.attempts.append((user, cookie))
            if self.hold is not None:
                self.hold.wait()
            stream.write(self.preface + b"PAM_PROMPT_ECHO_OFF Password: \n")
            try:
                answer = stream.readline()
            except ConnectionResetError:
                # The agent dropped the attempt with the answer unread, as a dismissal does.
                answer = b""
            if not answer:
                self.verdicts.append("closed")
            elif answer == PASSWORD.encode() + b"\n":
                stream.write(b"SUCCESS\n")
                self.verdicts.append("SUCCESS")
            elif answer == QUIET.encode() + b"\n":
                stream.write(b"FAILURE\n")
                self.verdicts.append("FAILURE")
            elif answer == LOCKED.encode() + b"\n":
                stream.write(f"PAM_TEXT_INFO {LOCKOUT}\nFAILURE\n".encode())
                self.verdicts.append("FAILURE")
            else:
                stream.write(f"PAM_ERROR_MSG {REFUSAL}\nFAILURE\n".encode())
                self.verdicts.append("FAILURE")


def start_agent(unit=UNIT, env=None, stderr=None):
    """The agent as `unit` runs it, from /usr/bin."""
    return subprocess.Popen([IN_UNIT, unit, AGENT], env=env, stderr=stderr)


def main():
    system = System()
    Helper()
    agent = start_agent()
    try:
        name = system.registered()
        system.begin(name, "rig-cookie-1", PKEXEC, [1000, 0])
        return agent.wait()
    finally:
        agent.terminate()


if __name__ == "__main__":
    sys.exit(main())
