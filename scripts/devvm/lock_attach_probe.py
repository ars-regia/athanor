#!/usr/bin/python3
"""lock_attach_probe.py: whether a process of the same uid may attach with ptrace to the running
athanor-lock in its shipped unit, under the per-user manager (doc_lock_and_prompts.md LP15, D43;
#1573).

Run as the session's user over SSH, so that this process is a sibling of the lock, never its
ancestor, as any other process of the user is. Three rows, each a line:

- lock: athanor-lock.service runs from its shipped file, with no drop-in but those a package
  installs under /usr/lib/systemd/user/; its main process keeps the session's user namespace,
  its environ is refused (it is not dumpable, D42) and PTRACE_ATTACH answers EPERM; the unit is still active
  afterwards with the same main process and restart count, so the answer is not that of a lock
  restarting in its dumpable window.
- dumpable: a transient unit of the user with no sandbox line runs `sleep`: its environ is read,
  so a refusal on the lock comes from the lock, not from this probe.
- userns: the same with ProtectSystem=strict, one of the lines D43 removed from the lock's unit:
  the unit gets a user namespace of its own and the attach succeeds. The positive control: an
  EPERM on the lock means the lock's unit creates no such namespace, not that this probe cannot
  attach. The lock's own unit is never changed.

Exits non-zero when a row differs from what is expected. The transient units are stopped on exit.
"""

import ctypes
import errno
import os
import subprocess
import sys

LOCK = "athanor-lock.service"
CONTROL = "athanor-ptrace-control"
PTRACE_ATTACH, PTRACE_DETACH = 16, 17


def systemctl(*args):
    return subprocess.run(
        ["systemctl", "--user", *args],
        capture_output=True,
        text=True,
        timeout=60,
        check=True,
    ).stdout.strip()


def show(unit, prop):
    return systemctl("show", "-P", prop, unit)


def environ(pid):
    try:
        with open(f"/proc/{pid}/environ", "rb") as f:
            f.read(1)
        return "read"
    except PermissionError:
        return "refused"


def attach(pid):
    """PTRACE_ATTACH on `pid`, detached at once: "attached" or the errno's name."""
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.ptrace(PTRACE_ATTACH, pid, None, None) == 0:
        os.waitpid(pid, 0)
        libc.ptrace(PTRACE_DETACH, pid, None, None)
        return "attached"
    return errno.errorcode.get(ctypes.get_errno(), "error")


def package(path):
    """The package that owns `path`, or None when no package does."""
    done = subprocess.run(
        ["rpm", "-qf", "--", path], capture_output=True, text=True, timeout=30
    )
    return " ".join(done.stdout.split()) if done.returncode == 0 else None


def same_userns(pid):
    # Read as root: the link of a process that is not dumpable is refused to its own uid.
    target = subprocess.run(
        ["sudo", "-n", "readlink", f"/proc/{pid}/ns/user"],
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    ).stdout.strip()
    return target == os.readlink("/proc/self/ns/user")


def measure(pid):
    return same_userns(pid), environ(pid), attach(pid)


def control(units, suffix, *properties):
    """Starts a transient `sleep` unit, named in `units` as soon as it may exist."""
    unit = f"{CONTROL}-{suffix}"
    args = ["systemd-run", "--user", "--collect", "--quiet", f"--unit={unit}"]
    for prop in properties:
        args += ["-p", prop]
    subprocess.run(args + ["sleep", "300"], check=True, timeout=60)
    units.append(unit)
    pid = int(show(f"{unit}.service", "MainPID"))
    if pid == 0:
        raise RuntimeError(f"{unit}.service has no main process")
    return unit, pid


def main():
    with open("/proc/sys/kernel/yama/ptrace_scope") as f:
        print(f"kernel.yama.ptrace_scope = {f.read().strip()}")
    rows = []
    state, pid = show(LOCK, "ActiveState"), int(show(LOCK, "MainPID"))
    if state != "active" or pid == 0:
        print(f"FAIL lock: {LOCK} is {state} with main process {pid}")
        return 1
    # The shipped unit, with no local override: no other file, and only drop-ins a package
    # installs under /usr, never one from /etc, /run or the home that could add a line back.
    fragment = show(LOCK, "FragmentPath")
    if fragment != f"/usr/lib/systemd/user/{LOCK}":
        print(f"FAIL lock: {LOCK} runs from {fragment!r}")
        return 1
    accepted = []
    for path in show(LOCK, "DropInPaths").split():
        owner = package(path)
        if not path.startswith("/usr/lib/systemd/user/") or owner is None:
            print(
                f"FAIL lock: {LOCK} has the drop-in {path}, owned by {owner or 'no package'}"
            )
            return 1
        accepted.append(f"{os.path.basename(path)} ({owner})")
    dropins = ", ".join(accepted) or "none"
    restarts = show(LOCK, "NRestarts")
    got = measure(pid)
    after = (
        show(LOCK, "ActiveState"),
        int(show(LOCK, "MainPID")),
        show(LOCK, "NRestarts"),
    )
    steady = after == ("active", pid, restarts)
    rows.append(
        (
            "lock",
            got,
            (True, "refused", "EPERM"),
            steady,
            f"pid {pid}, NRestarts {restarts} then {after[2]}, {after[0]}; "
            f"unit {fragment}, packaged drop-ins: {dropins}",
        )
    )
    units = []
    try:
        for name, props, expected in (
            ("dumpable", (), (True, "read", "EPERM")),
            ("userns", ("ProtectSystem=strict",), (False, "read", "attached")),
        ):
            unit, cpid = control(units, name, *props)
            rows.append(
                (name, measure(cpid), expected, True, f"{unit}.service pid {cpid}")
            )
    finally:
        for unit in units:
            # Not raised from here, which would hide the error that brought us here.
            if subprocess.run(
                ["systemctl", "--user", "stop", f"{unit}.service"], timeout=60
            ).returncode:
                print(f"WARN {unit}.service could not be stopped", file=sys.stderr)
    failed = False
    for name, (same, env, att), expected, steady, note in rows:
        ok = (same, env, att) == expected and steady
        failed |= not ok
        print(
            f"{'PASS' if ok else 'FAIL'} {name}: same user namespace {same}, "
            f"environ {env}, PTRACE_ATTACH {att}; {note}"
        )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
