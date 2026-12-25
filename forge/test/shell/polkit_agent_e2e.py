#!/usr/bin/python3
"""polkit_agent_e2e.py - athanor-polkit-agent under athanor-sulphur (doc_lock_and_prompts.md,
LP11; LP18 step 5). Run by `rig.sh polkit-agent-e2e` as RIG_HOLD of a scene
whose own client only holds the scene open, with the fakes of
polkit_agent_session.py: logind and polkitd on the rig's system bus, polkit's helper at its
real socket.

The agent runs as athanor-polkit-agent.service from /usr/bin/athanor-polkit-agent (in-unit.sh),
with NOTIFY_SOCKET at a datagram socket of this script's. It must show, in order:

- READY=1 only after polkitd has accepted the registration, which the fake holds for 1.5 s:
  a thread stamps each datagram as it arrives, so one sent during the hold fails the check;
- no process of the same uid that is not its ancestor reaches its memory (D42, D47): reading
  its /proc/<pid>/environ is refused where a dumpable control's is allowed. That half is the
  proof; PTRACE_ATTACH is refused too, which Yama's scope 1 does for any sibling anyway;
- polkitd's BeginAuthentication: an attempt with the helper for root, the identity of this
  uid, and the dialog on the accessibility bus as an alert dialog with a password field;
- a wrong password typed through wtype: the helper's FAILURE after PAM's error, which the
  alert keeps; then one whose FAILURE follows PAM's information alone, as pam_faillock's
  lockout does: the information stays and the alert says the agent's generic text; then one
  whose PAM error came before the prompt, as pam_fprintd's timeout does, and whose FAILURE
  follows nothing: the earlier attempt's information is gone and the alert says the generic
  text;
- the right one, after Enter starts a new attempt: the helper's SUCCESS and polkitd's call
  answered;
- a second request dismissed with Escape: polkitd's call answered Cancelled, and the helper's
  connection closed with no answer;
- a third request open at Super+Escape: its password field, focused and drawn with its ring and
  its caret until then, is neither, and the keys typed do not reach it; the session locks and the
  dialog closes; unlocked, it is shown again with its field focused and drawn so, and the right
  password typed with no click answers polkitd;
- NetworkManager's request for a Wi-Fi password, taken through the same steps: its answer is the
  password typed after the unlock;
- a fourth request: Show Text, chosen in the field's own menu, shows the text and the field keeps
  it shown; at Super+Escape with the menu open again the field is not focused, its text is hidden
  and the keys typed do not reach it; shown again after the unlock, Escape cancels it.

Then the same binary runs from rig-other-polkit-agent.service, a unit no allow-list line names:
the compositor refuses its dialog the overlay layer and closes it, and polkitd's call is
answered Failed.
"""

import os
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

import gi

sys.path.insert(0, str(Path(__file__).resolve().parent))
from atspi_check import (
    afresh,
    collect,
    extents_of,
    find_application,
    value_of,
    walk,
)
from polkit_agent_session import (
    LOCKED,
    LOCKOUT,
    PKEXEC,
    PASSWORD,
    QUIET,
    REFUSAL,
    SECURITY,
    TIMED_OUT,
    TIMEOUT,
    Helper,
    System,
    fail,
    start_agent,
    until,
)
from ring_check import MINIMUM, luminance, read_png

TAG = os.environ.get("RIG_TAG", "polkit-agent-e2e")
LOG = Path(f"/out/{TAG}-check.log")
NOTIFY = "/run/polkit-agent-notify.socket"
# Under the agent's 2 s timeout for a call of its own (bus.rs, ASK).
HOLD = 1.5
WTYPE = ["/repo/forge/test/shell/in-unit.sh", "rig-wtype.service", "/usr/bin/wtype"]
GRIM = ["/repo/forge/test/shell/in-unit.sh", "rig-grim.service", "/usr/bin/grim"]
CANCELLED = "org.freedesktop.PolicyKit1.Error.Cancelled"
FAILED = "org.freedesktop.PolicyKit1.Error.Failed"
GENERIC = "Sorry, that did not work. Try again."
# A test value, long enough for WPA.
WIFI_PASSWORD = "rigwifitest"
# Run as a separate process, a sibling of the agent rather than its ancestor, as an unconfined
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


def note(text):
    print(text, flush=True)
    with LOG.open("a", encoding="utf-8") as log:
        log.write(text + "\n")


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


def not_attachable(agent):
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
    environ, attach = probe(agent.pid)
    if environ != "refused" or attach != "EPERM":
        fail(
            f"a same-uid process reached the agent: environ {environ}, PTRACE_ATTACH {attach}"
        )
    note(
        "the agent is not dumpable: its environ refused where a dumpable control's is read;"
        " PTRACE_ATTACH EPERM, as Yama's scope 1 answers any sibling"
    )


class Notifications:
    """The agent's sd_notify datagrams, each stamped by a thread as it arrives."""

    def __init__(self, notify):
        self.notify = notify
        # (time of arrival, datagram)
        self.received = []
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            datagram = self.notify.recv(4096)
            self.received.append((time.monotonic(), datagram))


def ready_after_registration(system, notifications):
    """READY=1 arrives once polkitd has answered the registration, never while it is held."""
    name = system.registered()
    called, answered = system.registrations[0][:2]
    if answered - called < HOLD - 0.25:
        fail(f"polkitd's hold of {HOLD} s did not hold the registration")
    until("the agent sent no notification", lambda: notifications.received)
    received, datagram = notifications.received[0]
    if datagram != b"READY=1":
        fail(f"the first notification is {datagram!r}, not READY=1")
    if received < answered:
        fail("READY=1 came before polkitd accepted the registration")
    note(
        f"READY=1 {received - called:.1f} s after the registration, held {HOLD} s by polkitd"
    )
    return name


def press(*arguments):
    subprocess.run([*WTYPE, *arguments], check=True, timeout=TIMEOUT)


def dialog(Atspi):
    app = find_application(Atspi, "athanor-polkit-agent")
    if app is None:
        fail("athanor-polkit-agent is not on the accessibility bus")
    until(
        "the dialog has no alert dialog with a password field",
        lambda: (
            {"alert", "password text"}
            <= {role for role, _, showing, _ in walk(app, Atspi) if showing}
        ),
    )
    return app


def shown(app, Atspi, text):
    return any(name == text for _, name, showing, _ in walk(app, Atspi) if showing)


def authenticate(system, helper, name, Atspi):
    system.begin(name, "rig-cookie-1", PKEXEC, [1000, 0])
    until("the agent did not start an attempt with the helper", lambda: helper.attempts)
    if helper.attempts[0] != ("root", "rig-cookie-1"):
        fail(f"the attempt is {helper.attempts[0]}, not root's for rig-cookie-1")
    app = dialog(Atspi)
    until(
        "pkexec's program detail is not named",
        lambda: shown(app, Atspi, "Program: /usr/bin/true"),
    )
    note(
        "BeginAuthentication: an attempt for root, the dialog with its password field and pkexec's program"
    )

    press("nottheone")
    press("-k", "Return")
    until("the helper did not answer the wrong password", lambda: helper.verdicts)
    if helper.verdicts != ["FAILURE"]:
        fail(f"the helper answered {helper.verdicts}")
    until("PAM's error is not shown", lambda: shown(app, Atspi, REFUSAL))
    if shown(app, Atspi, GENERIC):
        fail("the agent's generic text replaced PAM's error")
    if system.results["rig-cookie-1"] is not None:
        fail("a wrong password answered polkitd")
    note(
        "a wrong password: the helper's FAILURE, PAM's error kept in the alert, polkitd still waits"
    )

    press(LOCKED)
    press("-k", "Return")
    until(
        "the helper did not answer the second attempt",
        lambda: len(helper.verdicts) == 2,
    )
    until("the generic refusal is not shown", lambda: shown(app, Atspi, GENERIC))
    if not shown(app, Atspi, LOCKOUT):
        fail("PAM's information, a lockout, was cleared at the failure")
    note(
        "a failure after PAM's information alone: the information kept, the agent's generic alert"
    )

    helper.preface = f"PAM_ERROR_MSG {TIMED_OUT}\n".encode()
    helper.hold = threading.Event()
    press(QUIET)
    press("-k", "Return")
    # The new attempt clears the second one's alert before PAM speaks: seen gone, so the alert
    # found below is the third failure's, not a stale one.
    until(
        "the agent did not start the third attempt", lambda: len(helper.attempts) == 3
    )
    until(
        "the second failure's alert survived into the third attempt",
        lambda: not shown(app, Atspi, GENERIC),
    )
    helper.hold.set()
    helper.hold = None
    until(
        "the helper did not answer the third attempt",
        lambda: len(helper.verdicts) == 3,
    )
    helper.preface = b""
    until(
        "no text after a failure whose PAM error the answer cleared",
        lambda: shown(app, Atspi, GENERIC),
    )
    if shown(app, Atspi, TIMED_OUT) or shown(app, Atspi, LOCKOUT):
        fail("an earlier PAM text survived into the next attempt's failure")
    note(
        "a failure after PAM's error before the prompt: the generic alert, no earlier text left"
    )

    press(PASSWORD)
    press("-k", "Return")
    result = system.answered("rig-cookie-1")
    if (
        helper.verdicts != ["FAILURE", "FAILURE", "FAILURE", "SUCCESS"]
        or result != "ok"
    ):
        fail(f"the right password: helper {helper.verdicts}, polkitd {result}")
    note(
        "the right password: a new attempt, the helper's SUCCESS, polkitd's call answered"
    )


def dismiss(system, helper, name, Atspi):
    system.begin(name, "rig-cookie-2", {}, [0])
    until(
        "the agent did not start the second request's attempt",
        lambda: len(helper.attempts) == 5,
    )
    app = dialog(Atspi)
    time.sleep(1)
    if any(name.startswith("Program") for _, name, _, _ in walk(app, Atspi)):
        fail("a request without the program detail has a program line")
    press("-k", "Escape")
    result = system.answered("rig-cookie-2")
    if result != CANCELLED:
        fail(f"Escape answered polkitd {result}, not Cancelled")
    until("the helper's connection did not close", lambda: len(helper.verdicts) == 5)
    if helper.verdicts[-1] != "closed":
        fail(f"Escape: the helper's attempt ended {helper.verdicts[-1]}")
    note(
        "Escape: polkitd's call answered Cancelled, the helper's connection closed unanswered"
    )


def field(Atspi):
    """The password field's (focused, characters), or None with no dialog on the bus."""
    app = find_application(Atspi, "athanor-polkit-agent")
    if app is None:
        return None

    def read():
        for entry in collect(app, lambda node: node.get_role_name() == "password text"):
            states = entry.get_state_set()
            if states.contains(Atspi.StateType.SHOWING):
                focused = states.contains(Atspi.StateType.FOCUSED)
                return focused, len(value_of(entry, Atspi))
        return None

    return afresh(read)


def marks(Atspi):
    """Whether the empty password field is drawn with its (ring, caret). Its focus on the bus says
    nothing of that: a surface without the keyboard has none there, whatever it draws. Read on
    the row through the field's middle, in a capture of the output, on which the compositor
    centres the dialog."""
    app = find_application(Atspi, "athanor-polkit-agent")
    entry = collect(app, lambda node: node.get_role_name() == "password text")[0]
    x, y, _, height = extents_of(entry, Atspi)
    # In tree order: the application, then its one window.
    _, _, *window = extents_of(collect(app, lambda _: True)[1], Atspi)
    shot = Path(f"/out/{TAG}-field.png")
    subprocess.run([*GRIM, str(shot)], check=True, timeout=TIMEOUT)
    *output, rows = read_png(shot.read_bytes())
    x += (output[0] - window[0]) // 2
    row = rows[y + (output[1] - window[1]) // 2 + height // 2]

    def line(pixels, beside):
        for pixel in pixels:
            dark, light = sorted((luminance(pixel), luminance(beside)))
            if (light + 0.05) / (dark + 0.05) >= MINIMUM:
                return True
        return False

    return line(row[x - 5 : x], row[x - 8]), line(row[x + 3 : x + 20], row[x + 30])


def escaped_then_locked(system, cookie, Atspi):
    """The request `cookie`, just made: Super+Escape, the lock and the unlock; its dialog is then
    open with its field empty and focused."""
    until(f"{cookie}: the field is not focused", lambda: field(Atspi) == (True, 0))
    until(
        f"{cookie}: the field has no ring or no caret",
        lambda: marks(Atspi) == (True, True),
    )
    press("-M", "logo", "-k", "Escape", "-m", "logo")
    until(
        "the field is still focused after Super+Escape",
        lambda: field(Atspi) == (False, 0),
    )
    press("away")
    time.sleep(1)
    if field(Atspi) != (False, 0):
        fail(f"after Super+Escape the field is {field(Atspi)}, not unfocused and empty")
    if (drawn := marks(Atspi)) != (False, False):
        fail(f"after Super+Escape the field is drawn with its (ring, caret) {drawn}")
    if system.results[cookie] is not None:
        fail(f"Super+Escape answered {cookie}")
    note(
        f"{cookie}, Super+Escape: the field is not focused, has no ring and no caret, and the"
        " keys typed do not reach it"
    )

    system.lock(True)
    until("the dialog is still open while locked", lambda: field(Atspi) is None)
    system.lock(False)
    until(
        "the dialog shown again after the unlock is not focused",
        lambda: field(Atspi) == (True, 0),
    )
    until(
        "the field shown again after the unlock has no ring or no caret",
        lambda: marks(Atspi) == (True, True),
    )


def system_password(system, helper, name, Atspi):
    system.begin(name, "rig-cookie-4", {}, [0])
    escaped_then_locked(system, "rig-cookie-4", Atspi)
    press(PASSWORD)
    press("-k", "Return")
    result = system.answered("rig-cookie-4")
    if helper.verdicts[-1] != "SUCCESS" or result != "ok":
        fail(f"after the unlock: helper {helper.verdicts}, polkitd {result}")
    note(
        "locked and unlocked: the dialog is back with its field focused, and the password typed"
        " with no click answers polkitd"
    )


def wifi_password(system, name, Atspi):
    system.ask(name, "rig-network", "Rig network")
    escaped_then_locked(system, "rig-network", Atspi)
    press(WIFI_PASSWORD)
    press("-k", "Return")
    result = system.answered("rig-network")
    if result != ({SECURITY: {"psk": WIFI_PASSWORD}},):
        fail(f"after the unlock NetworkManager got {result}")
    note(
        "the Wi-Fi dialog, locked and unlocked: the password typed with no click answers"
    )


def field_menu(system, helper, name, Atspi):
    """The field's own menu takes the keyboard and hands it back as it closes. Super+Escape
    takes the keyboard from the menu, which stays open, and the dialog does not get it."""
    system.begin(name, "rig-cookie-5", {}, [0])
    until(
        "the fourth request's field is not focused", lambda: field(Atspi) == (True, 0)
    )
    app = dialog(Atspi)
    press("half")
    press("-k", "Menu")
    until("the field's menu is not shown", lambda: shown(app, Atspi, "Select All"))
    press("-k", "End")
    press("-k", "Return")
    until("Show Text did not show the text", lambda: shown(app, Atspi, "Hide Text"))
    time.sleep(1)
    if not shown(app, Atspi, "Hide Text"):
        fail("the text Show Text showed is hidden again once the menu closed")
    note("the field's menu: Show Text shows the text, and the field keeps it shown")

    press("-k", "Menu")
    until(
        "the field's menu is not shown again", lambda: shown(app, Atspi, "Select All")
    )
    press("-M", "logo", "-k", "Escape", "-m", "logo")
    until(
        "Super+Escape from the field's menu left the field focused",
        lambda: field(Atspi) == (False, 4),
    )
    # With the keyboard still, the menu would take these for Show Text, and close.
    press("-k", "End")
    press("-k", "Return")
    time.sleep(1)
    if not shown(app, Atspi, "Select All") or shown(app, Atspi, "Hide Text"):
        fail("after Super+Escape the field's menu still takes the keys")
    if field(Atspi) != (False, 4):
        fail(f"after Super+Escape from the menu the field is {field(Atspi)}")
    note("Super+Escape from the field's menu: no focus, no keys, the text hidden")
    system.lock(True)
    until("the dialog is still open while locked", lambda: field(Atspi) is None)
    system.lock(False)
    until(
        "the dialog is not back with its field focused",
        lambda: field(Atspi) == (True, 0),
    )
    press("-k", "Escape")
    if system.answered("rig-cookie-5") != CANCELLED:
        fail("Escape did not cancel the request")


def refused_from_another_unit(system):
    other = start_agent("rig-other-polkit-agent.service")
    try:
        name = system.registered(2)
        system.begin(name, "rig-cookie-3", {}, [0])
        result = system.answered("rig-cookie-3")
        if result != FAILED:
            fail(f"the agent of another unit answered {result}, not Failed")
        log = Path(f"/out/{TAG}-compositor.log").read_text(errors="replace")
        if "not granted them was closed" not in log:
            fail("the compositor did not close the dialog of the agent of another unit")
        note(
            "from rig-other-polkit-agent.service: the overlay layer refused, the request Failed"
        )
    finally:
        other.terminate()
        other.wait(TIMEOUT)


def main():
    LOG.write_text("", encoding="utf-8")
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
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    system = System(hold=HOLD)
    helper = Helper()
    Path(NOTIFY).unlink(missing_ok=True)
    notify = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    notify.bind(NOTIFY)
    notifications = Notifications(notify)
    agent = start_agent(env=dict(os.environ, NOTIFY_SOCKET=NOTIFY))
    try:
        name = ready_after_registration(system, notifications)
        not_attachable(agent)
        authenticate(system, helper, name, Atspi)
        dismiss(system, helper, name, Atspi)
        system_password(system, helper, name, Atspi)
        wifi_password(system, name, Atspi)
        field_menu(system, helper, name, Atspi)
        if agent.poll() is not None:
            fail(f"the agent ended with {agent.returncode}")
    finally:
        agent.terminate()
        agent.wait(TIMEOUT)
    refused_from_another_unit(system)


if __name__ == "__main__":
    sys.exit(main())
