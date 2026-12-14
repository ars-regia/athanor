#!/usr/bin/python3
"""a11y_attach_probe.py DROPIN: whether a process of the same uid may attach with ptrace to the
running Orca (doc_accessibility.md AX4 as amended on 2026-12-10, D1 of #1599).

Runs in a session with a per-user manager, as the session's user, on Orca's real unit: the shell
rig has no user manager. Orca is restarted three times, each with one runtime drop-in named
athanor.conf in $XDG_RUNTIME_DIR/systemd/user/orca.service.d/, which takes the place of the
shipped file of that name:

- shipped: DROPIN's text. Orca keeps the session's user namespace, and PTRACE_ATTACH is refused
  with EPERM by Yama's scope 1; Orca is still active, with no restart, past its WatchdogSec=10.
- former: AX4's lines before the amendment. Orca gets a user namespace of its own, and the
  attach succeeds: the positive control, without which a refusal proves nothing.
- stock: an empty file, upstream's unit alone. The same as shipped, the baseline.

This process is not Orca's ancestor (Orca is the user manager's child), so Yama's scope 1 applies
to it as to any other process of the user. It prints one line per row and the unit that runs
speech-dispatcher, and exits non-zero when a row differs from what is expected. Every change is
undone on exit: the runtime drop-in is removed and Orca is left active or inactive as it was.
It never writes the screen reader's GSettings key.
"""

import ctypes
import errno
import os
import pathlib
import subprocess
import sys
import time

ORCA = "orca.service"
# AX4's lines as revision 4 wrote them, before the amendment of 2026-12-10, with "-" before the
# writable paths: without it a home with no Orca directory yet fails the unit at NAMESPACE.
FORMER = """[Service]
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=read-only
ReadWritePaths=-%h/.local/share/orca -%h/.config/orca
PrivateTmp=yes
RestrictAddressFamilies=AF_UNIX
IPAddressDeny=any
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
LockPersonality=yes
"""
# Past orca.service's WatchdogSec=10: a reader the filter stops is restarted by then.
SETTLE = 12
PTRACE_ATTACH, PTRACE_DETACH = 16, 17


def systemctl(*args):
    return subprocess.run(
        ["systemctl", "--user", *args],
        capture_output=True,
        text=True,
        timeout=60,
        check=True,
    ).stdout.strip()


def show(prop):
    return systemctl("show", "-P", prop, ORCA)


def attach(pid):
    """PTRACE_ATTACH on `pid`, detached at once: "attached" or the errno's name."""
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.ptrace(PTRACE_ATTACH, pid, None, None) == 0:
        os.waitpid(pid, 0)
        libc.ptrace(PTRACE_DETACH, pid, None, None)
        return "attached"
    return errno.errorcode.get(ctypes.get_errno(), "error")


def speech_unit():
    """The unit whose control group holds speech-dispatcher, or why there is none."""
    found = subprocess.run(
        ["pgrep", "-u", str(os.getuid()), "-x", "speech-dispatch"],
        capture_output=True,
        text=True,
        timeout=10,
    )
    pids = found.stdout.split()
    if not pids:
        return "not running"
    return (
        pathlib.Path(f"/proc/{pids[0]}/cgroup").read_text().strip().rsplit("/", 1)[-1]
    )


def row(name, dropin, text):
    dropin.write_text(text)
    systemctl("daemon-reload")
    try:
        systemctl("restart", ORCA)
    except subprocess.CalledProcessError as error:
        return name, None, None, f"{ORCA} did not start: {error.stderr.strip()}"
    restarts = show("NRestarts")
    pid = int(show("MainPID"))
    if pid == 0:
        return name, None, None, f"{ORCA} has no main process"
    same = os.readlink(f"/proc/{pid}/ns/user") == os.readlink("/proc/self/ns/user")
    got = attach(pid)
    time.sleep(SETTLE)
    state, again = show("ActiveState"), show("NRestarts")
    if state != "active" or again != restarts or int(show("MainPID")) != pid:
        return (
            name,
            same,
            got,
            f"{ORCA} did not stay up: {state}, NRestarts {restarts} then {again}",
        )
    return name, same, got, f"NoNewPrivileges={show('NoNewPrivileges')}"


def main(argv):
    if len(argv) != 2:
        print(__doc__.splitlines()[0], file=sys.stderr)
        return 2
    shipped = pathlib.Path(argv[1]).read_text()
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    if not runtime:
        print(
            "a11y_attach_probe: no XDG_RUNTIME_DIR: run it in the user's session",
            file=sys.stderr,
        )
        return 2
    directory = pathlib.Path(runtime, "systemd/user", f"{ORCA}.d")
    dropin = directory / "athanor.conf"
    if dropin.exists():
        print(
            f"a11y_attach_probe: {dropin} exists: not mine to replace", file=sys.stderr
        )
        return 2
    was_active = show("ActiveState") == "active"
    made = not directory.exists()
    directory.mkdir(parents=True, exist_ok=True)
    expected = {
        "shipped": (True, "EPERM"),
        "former": (False, "attached"),
        "stock": (True, "EPERM"),
    }
    failed = False
    try:
        for name, text in (("shipped", shipped), ("former", FORMER), ("stock", "")):
            name, same, got, note = row(name, dropin, text)
            ok = (same, got) == expected[name] and not note.startswith(ORCA)
            failed |= not ok
            print(
                f"{'PASS' if ok else 'FAIL'} {name}: same user namespace {same}, PTRACE_ATTACH {got}, {note}"
            )
        print(f"speech-dispatcher runs in: {speech_unit()}")
    finally:
        dropin.unlink(missing_ok=True)
        if made:
            directory.rmdir()
        systemctl("daemon-reload")
        systemctl("restart" if was_active else "stop", ORCA)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
