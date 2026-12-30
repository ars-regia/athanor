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

Then, READY=1 only from an agent that can show a prompt:

- the agent's origin check is left unanswered by the fake user manager, so the compositor refuses
  it the overlay layer: it ends with an error within the unit's TimeoutStartSec=, never registered
  and never ready; started again with the check answered, it is ready and shows a dialog;
- killed while the session is locked and started again, it is ready while locked, and a request
  made then is shown after the unlock. The compositor itself is locked, through
  ext-session-lock-v1, and logind's hint says so too;
- the same binary from rig-other-polkit-agent.service, a unit no allow-list line names: the
  compositor closes its surface on the overlay layer, and it ends as the first one did.
"""

import os
import shutil
import socket
import subprocess
import sys
import tempfile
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
    IN_UNIT,
    LOCKED,
    LOCKOUT,
    PKEXEC,
    PASSWORD,
    UNIT,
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
from fake_systemd import UNANSWERED
from ring_check import MINIMUM, luminance, read_png

TAG = os.environ.get("RIG_TAG", "polkit-agent-e2e")
LOG = Path(f"/out/{TAG}-check.log")
NOTIFY = "/run/polkit-agent-notify.socket"
# Under the agent's 2 s timeout for a call of its own (bus.rs, ASK).
HOLD = 1.5
# The unit's TimeoutStartSec=, in seconds.
START = 15
WTYPE = ["/repo/forge/test/shell/in-unit.sh", "rig-wtype.service", "/usr/bin/wtype"]
GRIM = ["/repo/forge/test/shell/in-unit.sh", "rig-grim.service", "/usr/bin/grim"]
CANCELLED = "org.freedesktop.PolicyKit1.Error.Cancelled"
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
# Locks the compositor's session, and unlocks it at a line on stdin: Wayland's raw wire protocol,
# as dumpable_client.py, since the rig has no Wayland binding for Python. It shows no surface, so
# the outputs are blank while it holds the lock.
LOCKER = r"""
import os, socket, struct, sys

wire = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
wire.settimeout(20)
wire.connect(os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]))
DISPLAY, REGISTRY, LISTED, MANAGER, LOCK, UNLOCKED = range(1, 7)
NAME = b"ext_session_lock_manager_v1\0"

def request(obj, opcode, payload=b""):
    wire.sendall(struct.pack("=II", obj, (8 + len(payload)) << 16 | opcode) + payload)

def read():
    data = b""
    while True:
        while len(data) < 8 or len(data) < struct.unpack_from("=I", data, 4)[0] >> 16:
            chunk = wire.recv(4096)
            if not chunk:
                sys.exit("the compositor closed the connection")
            data += chunk
        obj, word = struct.unpack_from("=II", data)
        opcode, body, data = word & 0xFFFF, data[8 : word >> 16], data[word >> 16 :]
        if (obj, opcode) == (DISPLAY, 0):
            sys.exit(f"the compositor sent wl_display.error: {body!r}")
        if (obj, opcode) == (LOCK, 1):
            sys.exit("the compositor finished the lock")
        yield obj, opcode, body

events = read()
# get_registry, then sync: the globals are listed before it is done.
request(DISPLAY, 1, struct.pack("=I", REGISTRY))
request(DISPLAY, 0, struct.pack("=I", LISTED))
manager = None
for obj, opcode, body in events:
    if obj == LISTED:
        break
    if (obj, opcode) == (REGISTRY, 0) and body[8 : 8 + len(NAME)] == NAME:
        manager = body[:4]
if manager is None:
    sys.exit("the session lock is not offered")
padded = NAME.ljust(-(-len(NAME) // 4) * 4, b"\0")
bound = struct.pack("=I", len(NAME)) + padded + struct.pack("=II", 1, MANAGER)
request(REGISTRY, 0, manager + bound)
request(MANAGER, 1, struct.pack("=I", LOCK))
while next(events)[:2] != (LOCK, 0):
    pass
print("locked", flush=True)
sys.stdin.readline()
# unlock_and_destroy, then sync: `finished` in the meantime ends the script with an error.
request(LOCK, 2)
request(DISPLAY, 0, struct.pack("=I", UNLOCKED))
while next(events)[0] != UNLOCKED:
    pass
print("unlocked", flush=True)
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

    def ready(self):
        """The times of arrival of READY=1; a run of a minute sends RESTART_RESET=1 too."""
        return [time for time, datagram in self.received if datagram == b"READY=1"]


def ready_after_registration(system, notifications, count=1):
    """The `count`th READY=1 arrives once polkitd has answered the `count`th registration, never
    while it is held."""
    name = system.registered(count)
    called, answered = system.registrations[count - 1][:2]
    if answered - called < HOLD - 0.25:
        fail(f"polkitd's hold of {HOLD} s did not hold the registration")
    until("the agent never said READY=1", lambda: len(notifications.ready()) >= count)
    received = notifications.ready()[count - 1]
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
    takes the keyboard from the menu, which closes, and the dialog does not get it."""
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
    press("away")
    press("-k", "Return")
    time.sleep(1)
    if shown(app, Atspi, "Select All"):
        fail("after Super+Escape the field's menu is still open")
    if shown(app, Atspi, "Hide Text"):
        fail("after Super+Escape from the menu the text is still shown")
    if field(Atspi) != (False, 4):
        fail(f"after Super+Escape from the menu the field is {field(Atspi)}")
    # The caret is not read: the field is not empty (`marks`).
    if marks(Atspi)[0]:
        fail("after Super+Escape from the menu the field is drawn with its ring")
    if system.results["rig-cookie-5"] is not None:
        fail("Super+Escape from the field's menu answered the request")
    note(
        "Super+Escape from the field's menu: the menu closed, no focus, no ring, no keys, the"
        " text hidden"
    )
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


def start_ready_agent(unit=UNIT):
    return start_agent(unit, env=dict(os.environ, NOTIFY_SOCKET=NOTIFY))


def ends_without_ready(system, notifications, unit, why):
    """The agent of `unit`, refused the overlay layer because `why`, ends with an error of its own
    within the unit's bound, and neither asks polkitd to register it nor says READY=1."""
    calls, ready = len(system.registration_calls), len(notifications.ready())
    agent = start_ready_agent(unit)
    started = time.monotonic()
    try:
        status = agent.wait(START)
    except subprocess.TimeoutExpired:
        status = None
        agent.terminate()
        agent.wait(TIMEOUT)
    took = time.monotonic() - started
    # What the agent sent just before it ended may still be on its way here.
    time.sleep(1)
    calls = len(system.registration_calls) - calls
    ready = len(notifications.ready()) - ready
    if calls or ready:
        fail(
            f"{why}: the agent asked to register {calls} times and said READY=1 {ready} times"
        )
    if status is None or status <= 0:
        fail(f"{why}: the agent did not end with an error in {START} s: {status}")
    note(
        f"{why}: it ended with {status} after {took:.1f} s, never asked to register and not"
        " ready"
    )


def cancelled_dialog(system, cookie, Atspi):
    """The dialog of `cookie` is open with its field focused, and Escape cancels it."""
    until(
        f"{cookie}: no dialog with its field focused", lambda: field(Atspi) == (True, 0)
    )
    press("-k", "Escape")
    if system.answered(cookie) != CANCELLED:
        fail(f"Escape answered {cookie} {system.results[cookie]}")


def an_unanswered_check_is_not_ready(system, notifications, Atspi):
    """Returns the agent started once the check is answered again, which runs on."""
    UNANSWERED.write_text(UNIT, encoding="utf-8")
    try:
        ends_without_ready(
            system, notifications, UNIT, "the origin check left unanswered"
        )
    finally:
        UNANSWERED.unlink()
    count = len(system.registrations) + 1
    agent = start_ready_agent()
    try:
        name = ready_after_registration(system, notifications, count)
        system.begin(name, "rig-cookie-6", {}, [0])
        cancelled_dialog(system, "rig-cookie-6", Atspi)
    except BaseException:
        agent.terminate()
        raise
    note("started again with the check answered: ready, and its dialog shown")
    return agent


def lock_compositor():
    """The compositor's session locked by a client of the allow-list's athanor-lock line, a copy of
    this interpreter at /usr/bin/athanor-lock as in compositor_e2e.py's dumpable()."""
    with tempfile.TemporaryDirectory() as directory:
        interpreter = Path(directory) / "athanor-lock"
        shutil.copy2(os.path.realpath(sys.executable), interpreter)
        locker = subprocess.Popen(
            [IN_UNIT, "athanor-lock.service", str(interpreter), "-I", "-c", LOCKER],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )
        # The client waits at most 20 s for the compositor, and then ends.
        if locker.stdout.readline() != "locked\n":
            locker.kill()
            fail(f"the compositor did not lock: {locker.wait(TIMEOUT)}")
    return locker


def unlock_compositor(locker):
    """The lock was held until now: the client ends with an error if the compositor took it."""
    out, _ = locker.communicate("\n", timeout=TIMEOUT)
    if locker.returncode != 0 or out != "unlocked\n":
        fail(f"the lock did not last until the unlock: {locker.returncode}")


def ready_while_locked(system, notifications, agent, Atspi):
    """`agent`, killed while the session is locked, is ready again before the unlock. The lock is
    the compositor's own, so READY=1 proves that the overlay layer is granted under it; logind's
    hint, which the agent holds its requests on, follows it as athanor-lock sets it."""
    locker = lock_compositor()
    system.lock(True)
    agent.kill()
    agent.wait(TIMEOUT)
    count = len(system.registrations) + 1
    agent = start_ready_agent()
    try:
        name = ready_after_registration(system, notifications, count)
        system.begin(name, "rig-cookie-7", {}, [0])
        time.sleep(1)
        if field(Atspi) is not None:
            fail("a dialog is shown while the session is locked")
        unlock_compositor(locker)
        system.lock(False)
        cancelled_dialog(system, "rig-cookie-7", Atspi)
    finally:
        locker.kill()
        system.lock(False)
        agent.terminate()
        agent.wait(TIMEOUT)
    note(
        "killed while the compositor is locked: ready again under the lock, the request shown"
        " after the unlock"
    )


def refused_from_another_unit(system, notifications):
    log = Path(f"/out/{TAG}-compositor.log")
    closed = "not granted them was closed"
    before = log.read_text(errors="replace").count(closed)
    unit = "rig-other-polkit-agent.service"
    ends_without_ready(system, notifications, unit, f"from {unit}")
    if log.read_text(errors="replace").count(closed) <= before:
        fail("the compositor did not close the surface of the agent of another unit")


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
    agent = start_ready_agent()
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
    agent = an_unanswered_check_is_not_ready(system, notifications, Atspi)
    ready_while_locked(system, notifications, agent, Atspi)
    refused_from_another_unit(system, notifications)


if __name__ == "__main__":
    sys.exit(main())
