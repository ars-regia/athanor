#!/usr/bin/python3
"""restart_e2e.py - the shell's units under a real user manager: a program that ends by itself on
SIGTERM starts again, one that is stopped stays stopped, and the programs run again after their
session bus ended. Run by `rig.sh restart-e2e` inside the rig's container, never on a host: it
writes /usr and starts `systemd --user`.

The units are the shipped files of the packages, under /usr/lib/systemd/user, and the programs the
built ones, on athanor-sulphur's headless backend, with the origin check answered by the real user
manager. The session bus is the user's dbus.service behind dbus.socket, as in the image: the
script ends the bus and starts nothing, the first connection to the socket starts it again. A bus
that cannot start again is not covered: the programs then use up their start limit in seconds.
One drop-in sends the programs' output to /out/restart-e2e and records how each run ended; it also
lifts the units' own mounts, which a container may not make, and sets nothing about restarts.
athanor-desktop.service is a stand-in, since the units only need it active.

Each expectation is printed, with the number of restarts, the result of the unit, the ends of its
runs and the failures its crash-loop counter (doc_shell.md, SH8) holds; the script exits 1 if one
fails.
"""

import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

REPO = Path("/repo")
OUT = Path("/out/restart-e2e")
UNITS = Path("/usr/lib/systemd/user")
RUNTIME = Path(os.environ["XDG_RUNTIME_DIR"])
CGROUPS = Path("/sys/fs/cgroup")
# GIO ends these with SIGTERM when it loses the session bus; the others exit 1 when they lose
# their bus name.
ENDED_BY_SIGTERM = ("bar", "dock", "wallpaper", "a11y")
# These write a crash-loop record at each start; the others keep none.
COUNTED = ("bar", "dock", "control-center", "launcher", "library")
# Each must be in /out/bin.
PROGRAMS = (
    "bar",
    "dock",
    "control-center",
    "launcher",
    "library",
    "settings",
    "wallpaper",
    "a11y",
)
DESKTOP = """[Unit]
Description=Stand-in of the session's gate
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/bin/true
"""
COMPOSITOR = """[Unit]
Description=The rig's compositor
[Service]
ExecStart=/usr/bin/athanor-sulphur --headless --output 1280x800@1
StandardOutput=append:/out/restart-e2e/compositor.log
StandardError=append:/out/restart-e2e/compositor.log
"""
failures = []


def expect(what, passed, seen: object = ""):
    print(f"{'ok' if passed else 'FAIL'}: {what}" + (f"\n    {seen}" if seen else ""))
    if not passed:
        failures.append(what)


def until(condition, seconds):
    deadline = time.monotonic() + seconds
    while not condition():
        if time.monotonic() > deadline:
            return False
        time.sleep(0.05)
    return True


def systemctl(*args, check=True):
    # The manager's private socket: it answers with no session bus.
    return subprocess.run(
        ["systemctl", "--user", *args],
        check=check,
        capture_output=True,
        text=True,
        timeout=60,
    ).stdout


def unit(program):
    return f"athanor-{program}.service"


def show(name):
    wanted = "ActiveState,SubState,Result,NRestarts,MainPID,ExecMainCode,ExecMainStatus"
    lines = systemctl("show", name, "-p", wanted).splitlines()
    return dict(line.split("=", 1) for line in lines)


def running(name, other_than="0"):
    """Whether the unit runs, with a main process other than `other_than`."""
    state = show(name)
    return (
        state["ActiveState"] == "active"
        and state["SubState"] == "running"
        and state["MainPID"] not in ("0", other_than)
    )


def ends(program):
    """How each run of the program ended, as systemd told its ExecStopPost."""
    path = OUT / f"{program}.ends"
    return path.read_text(encoding="utf-8").split("\n")[:-1] if path.exists() else []


def record(program):
    return RUNTIME / f"athanor-{program}" / "failures"


def counted(program):
    """The failures in the program's crash-loop record."""
    path = record(program)
    text = path.read_text(encoding="utf-8") if path.exists() else ""
    return sum(line.strip().isdigit() for line in text.splitlines())


def report(program, before):
    state = show(unit(program))
    return (
        f"{state} ends={ends(program)[before:]} crash-loop failures={counted(program)}"
    )


def install():
    if not Path("/run/.containerenv").exists():
        sys.exit("restart_e2e.py: only inside the rig's container")
    shutil.rmtree(OUT, ignore_errors=True)
    OUT.mkdir()
    for name in ("sulphur", *PROGRAMS):
        shutil.copy(f"/out/bin/athanor-{name}", "/usr/bin/")
    for program in PROGRAMS:
        shipped = (
            REPO
            / f"forge/specs/athanor-{program}/athanor-{program}-1.0.0/data/{unit(program)}"
        )
        shutil.copy(shipped, UNITS)
        drop_in = UNITS / f"{unit(program)}.d"
        drop_in.mkdir(exist_ok=True)
        (drop_in / "rig.conf").write_text(
            "[Service]\n"
            f"StandardOutput=append:{OUT}/{program}.ends\n"
            f"StandardError=append:{OUT}/{program}.log\n"
            "ExecStopPost=/usr/bin/bash -c 'echo $SERVICE_RESULT $EXIT_CODE $EXIT_STATUS'\n"
            "ProtectSystem=no\nProtectHome=no\nPrivateTmp=no\nReadWritePaths=\n"
            "ProtectKernelTunables=no\nProtectKernelModules=no\nProtectKernelLogs=no\n"
            "ProtectControlGroups=no\n",
            encoding="utf-8",
        )
    (UNITS / "athanor-desktop.service").write_text(DESKTOP, encoding="utf-8")
    (UNITS / "rig-compositor.service").write_text(COMPOSITOR, encoding="utf-8")
    share = Path("/usr/share/athanor/sulphur")
    share.mkdir(parents=True, exist_ok=True)
    shutil.copy(
        REPO
        / "forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/data/privileged-clients",
        share,
    )
    schemas = Path("/usr/share/glib-2.0/schemas")
    shutil.copytree(
        REPO / f"forge/specs/athanor-system-config/SOURCES{schemas}",
        schemas,
        dirs_exist_ok=True,
    )
    subprocess.run(["glib-compile-schemas", "--strict", schemas], check=True)


def keep_journal(records):
    with (OUT / "journal.log").open("wb", buffering=0) as log:
        while True:
            log.write(records.recv(1 << 20) + b"\n")


def start_manager():
    """The user manager in its own cgroup, as the system's systemd starts it, and the system bus
    whose systemd vouches for it."""
    uid = os.getuid()
    cgroup = CGROUPS / f"user.slice/user-{uid}.slice/user@{uid}.service"
    cgroup.mkdir(parents=True)
    # What says that systemd booted the machine, without which a user manager does not run.
    Path("/run/systemd/system").mkdir(parents=True, exist_ok=True)
    log = (OUT / "manager.log").open("w", encoding="utf-8")
    # dbus-broker's launcher ends at once without a journal to write to.
    journal = Path("/run/systemd/journal/socket")
    journal.parent.mkdir(parents=True, exist_ok=True)
    journal.unlink(missing_ok=True)
    records = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    records.bind(str(journal))
    threading.Thread(target=keep_journal, args=(records,), daemon=True).start()
    manager = subprocess.Popen(
        [
            "/usr/bin/bash",
            "-c",
            f"echo $$ > {cgroup}/cgroup.procs && exec /usr/lib/systemd/systemd --user --log-target=console",
        ],
        stdout=log,
        stderr=log,
    )
    if not until(lambda: (RUNTIME / "systemd/private").exists(), 20):
        sys.exit("restart_e2e.py: the user manager did not start; see manager.log")
    Path("/run/dbus").mkdir(exist_ok=True)
    config = Path("/tmp/rig-system-bus.conf")
    config.write_text(
        "<busconfig><include>/usr/share/dbus-1/session.conf</include></busconfig>\n",
        encoding="utf-8",
    )
    address = "/run/dbus/system_bus_socket"
    subprocess.Popen(
        [
            "dbus-daemon",
            f"--config-file={config}",
            "--nofork",
            f"--address=unix:path={address}",
        ],
        stdout=log,
        stderr=log,
    )
    until(Path(address).exists, 10)
    fake = subprocess.Popen(
        [
            "python3",
            "-B",
            REPO / "forge/test/shell/fake_systemd.py",
            "--manager",
            str(manager.pid),
            OUT / "origin.log",
        ],
        stdout=subprocess.PIPE,
        stderr=log,
        text=True,
    )
    if fake.stdout is None or fake.stdout.readline() != "ready\n":
        sys.exit("restart_e2e.py: the system's systemd did not start; see manager.log")


def start_session():
    systemctl("start", "dbus.socket")
    print(
        "session bus:",
        systemctl("show", "dbus.service", "-p", "Id,ExecStart").replace("\n", " "),
    )
    systemctl("start", "rig-compositor.service")

    def displays():
        return [p for p in RUNTIME.glob("wayland-*") if p.suffix != ".lock"]

    if not until(displays, 30):
        sys.exit("restart_e2e.py: no compositor; see compositor.log")
    systemctl(
        "set-environment",
        f"WAYLAND_DISPLAY={displays()[0].name}",
        f"DBUS_SESSION_BUS_ADDRESS=unix:path={RUNTIME}/bus",
        "LC_ALL=C.UTF-8",
        "LIBGL_ALWAYS_SOFTWARE=1",
    )
    systemctl("start", "athanor-desktop.service")


def fresh(program):
    """The unit started with no restart, failure or record behind it."""
    name = unit(program)
    systemctl("stop", name)
    systemctl("reset-failed", name, check=False)
    record(program).unlink(missing_ok=True)
    before = len(ends(program))
    systemctl("start", name, check=False)
    if not running(name):
        expect(f"{program}: its unit starts", False, report(program, before))
    return before


def ends_by_itself(program):
    name = unit(program)
    before = fresh(program)
    pid = show(name)["MainPID"]
    if pid == "0":
        expect(f"{program}: it runs before its SIGTERM", False, report(program, before))
        return
    os.kill(int(pid), signal.SIGTERM)
    expect(
        f"{program}: it ends by itself on SIGTERM and its unit is active again",
        until(lambda: running(name, pid), 10),
        report(program, before),
    )


def stays_stopped(program):
    name = unit(program)
    before = fresh(program)
    systemctl("stop", name)
    time.sleep(1)
    expect(
        f"{program}: stopped, it stays stopped",
        show(name)["ActiveState"] == "inactive",
        report(program, before),
    )


def bus_ends():
    """The session bus dies under the running programs."""
    before = {program: fresh(program) for program in PROGRAMS}
    time.sleep(3)
    pids = {program: show(unit(program))["MainPID"] for program in PROGRAMS}
    state = show("dbus.service")
    bus = state["MainPID"]
    # Signalling 0 would end this script's own process group.
    if bus == "0":
        expect("the session bus runs before it is ended", False, state)
        return
    os.kill(int(bus), signal.SIGKILL)
    for program in PROGRAMS:
        if pids[program] == "0":
            expect(f"{program}: it still runs before the bus is ended", False)
            continue
        # A main process other than the one before: it ended, and its unit started again.
        expect(
            f"{program}: the bus ended, and its unit is active again",
            until(lambda p=program: running(unit(p), pids[p]), 15),
            report(program, before[program]),
        )
    expect(
        "the bus' socket started it again",
        running("dbus.service", bus),
        show("dbus.service"),
    )
    time.sleep(5)
    for program in PROGRAMS:
        expect(
            f"{program}: the bus ended, and it still runs 5 s later",
            running(unit(program)),
            report(program, before[program]),
        )
        # One that starts over and over can be up at that moment.
        restarts = int(show(unit(program))["NRestarts"])
        expect(
            f"{program}: the bus ended, and it started again fewer than 5 times",
            restarts < 5,
            restarts,
        )
        if program in COUNTED:
            expect(
                f"{program}: the bus ended, and its crash-loop counter is under the reduced state's",
                record(program).exists() and counted(program) < 5,
                f"{record(program)}: exists={record(program).exists()}, failures={counted(program)}",
            )


def main():
    install()
    start_manager()
    start_session()
    for program in ENDED_BY_SIGTERM:
        ends_by_itself(program)
    for program in PROGRAMS:
        stays_stopped(program)
    bus_ends()
    (OUT / "failures.json").write_text(json.dumps(failures), encoding="utf-8")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
