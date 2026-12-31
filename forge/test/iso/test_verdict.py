#!/usr/bin/env python3
"""Checks that the acceptance test reports what actually happened.

Run it directly: python3 forge/test/iso/test_verdict.py

Everything here guards against a quiet wrong answer. A virtual machine that will not boot
is loud and needs no test; what does not announce itself is a verdict that calls a broken
run green, a console that types the wrong thing at GRUB and leaves the installer waiting
for a person, a check that mistakes the installed system's own GRUB for a reinstall and
stops the run just as it was about to succeed, or a console that has its answer and keeps
waiting anyway, which is what turned a twelve-minute run into ninety.

So: the cases that decide a pass or a fail, the boot commands console.py sends, the
markers it recognises across chunk boundaries, when it stops, and the PNG conversion,
checked on the pixels rather than on the file existing.
"""

import hashlib
import json
import os
import pathlib
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib

HERE = pathlib.Path(__file__).resolve().parent
# The repository the fake ISO of these tests was built from.
ISO_REPOSITORY = "ghcr.io/acme/athanor-system"


SENTINEL_PIXEL = bytes((0x12, 0xEB, 0x5A))


def ppm(pixels: list[bytes], width: int = 4) -> bytes:
    """A binary PPM of `pixels`, RGB triples, `width` to a row, as QEMU's screendump writes it."""
    return f"P6\n{width} {len(pixels) // width}\n255\n".encode() + b"".join(pixels)


# The two screendumps of a lock stage that passes: the sentinel over the whole screen before the
# lock, and none of it while locked.
GOOD_SHOTS = {
    "screen-sentinel.ppm": ppm([SENTINEL_PIXEL] * 16),
    "screen-lock-wrong.ppm": ppm([bytes(3)] * 16),
}


def verdict(
    tmp: pathlib.Path, phases, qemu_status=0, *extra: str, files: dict[str, str] | None = None,
    serial: bytes = b"console output\n", digest: str = "", layers: str = "",
    shots: dict[str, bytes] | None = None,
):
    out = tmp / "run"
    shutil.rmtree(out, ignore_errors=True)
    out.mkdir(parents=True)
    for name, data in (GOOD_SHOTS if shots is None else shots).items():
        (out / name).write_bytes(data)
    (out / "phases.txt").write_text("".join(f"{n} {t}\n" for n, t in phases))
    (out / "serial.log").write_bytes(serial)
    for name, text in (files or {}).items():
        (out / name).write_text(text)
    proc = subprocess.run(
        [sys.executable, str(HERE / "verdict.py"), str(out), "900", str(qemu_status), *extra],
        capture_output=True,
        text=True,
        env={**os.environ, "ATHANOR_ISO_DIGEST": digest, "ATHANOR_ISO_LAYERS": layers},
    )
    return proc.returncode, (out / "verdict.md").read_text()


def test_pass(tmp: pathlib.Path) -> None:
    code, report = verdict(
        tmp,
        [
            ("installed", 100),
            ("kickstart-done", 110),
            ("profile-ok", 390),
            ("karg-compress-ok", 395),
            ("origin-stable-signed", 397),
            ("locale-saved", 398),
            ("greeter-alive", 400),
            ("session-alive", 460),
            ("grants-kept", 461),
            ("settings-alive", 500),
            ("sentinel-up", 505),
            ("lock-locked", 510),
            ("lock-wrong-ok", 520),
            ("lock-unlocked", 530),
            ("mok-enrolled", 380),
        ],
    )
    assert code == 0, f"a complete run must pass, got {code}"
    assert "**PASS**" in report, report
    assert "kernel profile holds: profile-ok" in report, report
    assert "btrfs compression karg: karg-compress-ok" in report, report
    assert "follows :stable, signed: origin-stable-signed" in report, report
    assert "language and keyboard of the installer saved: locale-saved" in report, report
    assert "first boot to greeter: 300s" in report, report
    assert "greeter to session: 60s" in report, report
    assert "session to settings: 40s" in report, report
    assert "Secure Boot certificate enrolled: mok-enrolled" in report, report
    assert "no pixel of the sentinel window on the locked screen: none while locked" in report, report


COMPLETE = [
    ("installed", 100),
    ("kickstart-done", 110),
    ("profile-ok", 390),
    ("karg-compress-ok", 395),
    ("origin-stable-signed", 397),
    ("locale-saved", 398),
    ("greeter-alive", 400),
    ("session-alive", 460),
    ("grants-kept", 461),
    ("settings-alive", 500),
    ("sentinel-up", 505),
    ("lock-locked", 510),
    ("lock-wrong-ok", 520),
    ("lock-unlocked", 530),
    ("mok-enrolled", 380),
]


def test_verdict_json_on_pass(tmp: pathlib.Path) -> None:
    """The promotion reads a machine verdict, never the Markdown report (UD4, UD17)."""
    code, _ = verdict(tmp, COMPLETE)
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    # The MOK check is taken out first; test_mok_missing_fails is about it.
    assert code == 0 and data["pass"] is True and data["checks"].pop("mok") is True, data
    assert data["checks"] == {
        "installed": True, "kickstart-done": True, "profile": True, "karg": True,
        "origin": True, "greeter": True, "session": True, "settings": True, "no-guest-failure": True,
        "session-grants": True, "locale": True, "lock-locked": True, "lock-wrong-pam": True, "lock-unlocked": True,
        "lock-sentinel": True,
    }, data


def test_verdict_json_on_guest_failure(tmp: pathlib.Path) -> None:
    """A panic after a complete run is a fail in the JSON as in the report."""
    code, report = verdict(tmp, COMPLETE + [("panic", 510)])
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code != 0 and "**FAIL**" in report, report
    assert data["pass"] is False and data["checks"]["no-guest-failure"] is False, data


def test_session_without_settings_fails(tmp: pathlib.Path) -> None:
    """A desktop that came up is not the whole gate: Settings has to open inside it."""
    code, report = verdict(
        tmp,
        [
            ("installed", 100),
            ("kickstart-done", 110),
            ("greeter-alive", 400),
            ("session-alive", 460),
            ("settings-dead", 500),
        ],
    )
    assert code != 0, "a run whose Settings died passed"
    assert "**FAIL**" in report, report
    assert "settings opened: NO" in report, report


def test_profile_drift_fails(tmp: pathlib.Path) -> None:
    """A desktop that works on a kernel profile that does not hold is not a pass: the
    installed system is not the one the profile describes."""
    code, report = verdict(
        tmp,
        [
            ("installed", 100),
            ("kickstart-done", 110),
            ("profile-drift", 390),
            ("karg-compress-ok", 395),
            ("greeter-alive", 400),
            ("session-alive", 460),
            ("settings-alive", 500),
        ],
    )
    assert code != 0, "a run whose kernel profile drifted passed"
    assert "**FAIL**" in report, report
    assert "kernel profile holds: NO" in report, report


def test_profile_unreadable_fails(tmp: pathlib.Path) -> None:
    """A desktop that works when the kernel profile itself could not be read is not a
    pass either: an unreadable profile proves nothing about the installed system."""
    code, report = verdict(
        tmp,
        [
            ("installed", 100),
            ("kickstart-done", 110),
            ("profile-unreadable", 390),
            ("karg-compress-ok", 395),
            ("greeter-alive", 400),
            ("session-alive", 460),
            ("settings-alive", 500),
        ],
    )
    assert code != 0, "a run whose kernel profile could not be read passed"
    assert "**FAIL**" in report, report
    assert "kernel profile holds: NO" in report, report


def test_karg_missing_fails(tmp: pathlib.Path) -> None:
    """A btrfs root that booted without rootflags=compress=zstd:1 is a failed install,
    however well the desktop came up.

    The argument is set by the installer's %post and by nothing else, so its absence
    means that %post did not do its job -- which is exactly what happened in run
    35280318314, where the call aborted the installation outright. A quieter breakage
    that merely skipped the argument would leave a machine mounting its root
    uncompressed for good, and every other check in this gate would still be green.
    """
    code, report = verdict(
        tmp,
        [
            ("installed", 100),
            ("kickstart-done", 110),
            ("profile-ok", 390),
            ("karg-compress-missing", 395),
            ("greeter-alive", 400),
            ("session-alive", 460),
            ("settings-alive", 500),
        ],
    )
    assert code != 0, "a btrfs root without the compression karg passed"
    assert "**FAIL**" in report, report
    assert "btrfs compression karg: NO" in report, report


def test_karg_unreadable_fails(tmp: pathlib.Path) -> None:
    """A guest that could not say what its root filesystem is has not answered the
    question, and an unanswered question is not a pass. /sysroot is the physical root on
    every system this ISO installs; one where it cannot be stat'ed is not that system."""
    code, report = verdict(
        tmp,
        [
            ("installed", 100),
            ("kickstart-done", 110),
            ("profile-ok", 390),
            ("karg-compress-unreadable", 395),
            ("greeter-alive", 400),
            ("session-alive", 460),
            ("settings-alive", 500),
        ],
    )
    assert code != 0, "a run that could not read its root filesystem passed"
    assert "**FAIL**" in report, report
    assert "btrfs compression karg: NO" in report, report


def test_karg_not_applicable_passes(tmp: pathlib.Path) -> None:
    """On a root that is not btrfs the installer sets nothing, on purpose: ext4 and xfs
    refuse the option and would not mount. The run must pass and say so rather than
    report a missing argument that was never meant to be there.

    The acceptance VM installs on btrfs today (collaudo.ks autopart --type=btrfs), so
    this case is the honesty of the check rather than a case it meets: the guest decides
    which answer applies, from its own /sysroot, and the gate cannot be made green by a
    filesystem the test assumed.
    """
    code, report = verdict(
        tmp,
        [
            ("installed", 100),
            ("kickstart-done", 110),
            ("profile-ok", 390),
            ("karg-compress-not-applicable", 395),
            ("origin-stable-signed", 397),
            ("locale-saved", 398),
            ("greeter-alive", 400),
            ("session-alive", 460),
            ("grants-kept", 461),
            ("settings-alive", 500),
            ("sentinel-up", 505),
            ("lock-locked", 510),
            ("lock-wrong-ok", 520),
            ("lock-unlocked", 530),
            ("mok-enrolled", 380),
        ],
    )
    assert code == 0, f"a non-btrfs root must pass without the karg, got {code}"
    assert "**PASS**" in report, report
    assert "btrfs compression karg: karg-compress-not-applicable" in report, report


def test_greeter_without_session_fails(tmp: pathlib.Path) -> None:
    """A greeter that takes the password and produces no desktop is the failure the
    login step exists to catch; it is not a pass because the greeter was there."""
    code, report = verdict(
        tmp, [("installed", 100), ("kickstart-done", 110), ("greeter-alive", 400)]
    )
    assert code != 0, "a run that never reached a session passed"
    assert "**FAIL**" in report, report
    assert "greeter reached: greeter-alive" in report, report
    assert "session started: NO" in report, report


def test_greetd_starting_is_not_a_greeter(tmp: pathlib.Path) -> None:
    """The unit starting and the target being reached are not a greeter on screen.

    Run 34384585109 had both on the console while the greeter it started was aborting
    three seconds in, three times, until the start limit. Only the guest's own report
    of a session still alive settles it.
    """
    code, report = verdict(
        tmp,
        [
            ("installed", 100),
            ("kickstart-done", 110),
            ("login-prompt", 300),
            ("greeter-unit", 310),
            ("graphical-target", 311),
        ],
    )
    assert code == 1, "greetd starting is not the greeter being up"
    assert "greeter reached: NO" in report, report


def test_installed_but_no_greeter(tmp: pathlib.Path) -> None:
    # The half that most needs to be told apart: the disk was written, nothing started.
    code, report = verdict(
        tmp, [("installed", 100), ("kickstart-done", 110)], qemu_status=124
    )
    assert code == 1, "a run that never reached a session must fail"
    assert "installer finished: yes" in report, report
    assert "greeter reached: NO" in report, report
    assert "killed by the timeout" in report, report


def test_text_login_is_not_a_greeter(tmp: pathlib.Path) -> None:
    """The gate is the greeter, not a serial getty.

    Run 34259567237 installed correctly, booted, and reached `athanor login:` with no
    trace of greetd anywhere in its console. The verdict called that a pass. A text login
    prompt appears on the way to graphical.target, so it proves the system booted and
    nothing at all about the session.
    """
    code, report = verdict(
        tmp,
        [("installed", 100), ("kickstart-done", 110), ("login-prompt", 400)],
        qemu_status=124,
    )
    assert code == 1, "a boot that only reached a text login must not pass"
    assert "greeter reached: NO" in report, report


def test_panic_fails_despite_markers(tmp: pathlib.Path) -> None:
    # A login prompt after a panic is not a pass: the guest already broke.
    code, report = verdict(
        tmp,
        [("installed", 1), ("kickstart-done", 2), ("login-prompt", 3), ("panic", 4)],
    )
    assert code == 1, "a panic must fail the run"
    assert "guest failures seen: panic" in report, report


def test_reinstall_loop_fails(tmp: pathlib.Path) -> None:
    # The machine booted the ISO again instead of the disk it had just written. Every
    # install marker is present, several times over, and the run still proves nothing
    # about first boot, so it must fail and say which way.
    code, report = verdict(
        tmp,
        [("installed", 100), ("kickstart-done", 110), ("reinstall-loop", 700)],
        qemu_status=124,
    )
    assert code == 1, "a guest that reinstalls in a loop must fail"
    assert "guest failures seen: reinstall-loop" in report, report


def test_nothing_recorded(tmp: pathlib.Path) -> None:
    # No phases file at all: a verdict, not a traceback.
    out = tmp / "empty"
    out.mkdir(parents=True, exist_ok=True)
    proc = subprocess.run(
        [sys.executable, str(HERE / "verdict.py"), str(out), "900", "1"],
        capture_output=True,
        text=True,
    )
    assert proc.returncode == 1, proc.stdout + proc.stderr
    assert "**FAIL**" in proc.stdout, proc.stdout


def test_screenshot_keeps_the_pixels(tmp: pathlib.Path) -> None:
    shots = tmp / "shots"
    shots.mkdir(parents=True, exist_ok=True)
    width, height = 4, 3
    pixels = bytes([255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255] * height)
    ppm = shots / "screen-001.ppm"
    ppm.write_bytes(b"P6\n%d %d\n255\n" % (width, height) + pixels)

    subprocess.run(
        [sys.executable, str(HERE / "screenshots.py"), str(shots)], check=True
    )
    png = (shots / "screen-001.png").read_bytes()
    assert png[:8] == b"\x89PNG\r\n\x1a\n", "not a PNG"
    assert not ppm.exists(), "the PPM should be replaced, not kept"

    idat = png.index(b"IDAT") + 4
    length = struct.unpack(">I", png[idat - 8 : idat - 4])[0]
    raw = zlib.decompress(png[idat : idat + length])
    stride = width * 3
    # Drop the per-scanline filter byte and compare with what went in.
    back = b"".join(
        raw[y * (stride + 1) + 1 : (y + 1) * (stride + 1)] for y in range(height)
    )
    assert back == pixels, "the image changed on the way through"


def test_console_boots_our_kickstart(tmp: pathlib.Path) -> None:
    """console.py must name our kickstart at GRUB, in the order GRUB accepts."""
    if not hasattr(socket, "AF_UNIX"):
        # QEMU serves its console on a unix socket, so this check only means something
        # where the test itself runs. Skipping rather than failing keeps the suite usable
        # from a Windows workstation while it still runs in full on the job's runner.
        print("  skip test_console_boots_our_kickstart: no unix sockets here")
        return

    run = tmp / "console"
    shutil.rmtree(run, ignore_errors=True)
    run.mkdir(parents=True)
    sock = str(run / "serial.sock")

    server = socket.socket(socket.AF_UNIX)
    server.bind(sock)
    server.listen(1)
    proc = subprocess.Popen(
        [
            sys.executable,
            str(HERE / "console.py"),
            sock,
            str(run / "serial.log"),
            str(run / "phases.txt"),
            str(run / "monitor.sock"),
        ],
        stdout=subprocess.DEVNULL,
        env={**os.environ, "ATHANOR_CONSOLE_PACE": "0.01", "ATHANOR_ISO_REPOSITORY": ISO_REPOSITORY},
    )
    try:
        conn, _ = server.accept()
        conn.settimeout(2)
        conn.sendall(b"GRUB version 2.12\r\n")

        typed = b""
        deadline = time.time() + 30
        while time.time() < deadline:
            try:
                typed += conn.recv(65536)
            except socket.timeout:
                pass
            if typed.rstrip().endswith(b"boot"):
                break
        assert b"search --no-floppy" in typed, typed[:200]
        assert b"inst.ks=hd:LABEL=ATHANORKS:/collaudo.ks" in typed, typed[:400]
        assert b"initrd /images/pxeboot/initrd.img" in typed, (
            "the initrd was never named"
        )
        assert typed.rstrip().endswith(b"boot"), typed[-40:]

        # Markers split across reads, which is how a real console delivers them.
        conn.sendall(b"Install fin")
        time.sleep(0.4)
        conn.sendall(b"ished\r\n")
        time.sleep(0.4)
        conn.sendall(b"Athanor kickstart finished\r\n")
        time.sleep(0.4)
        # As systemd prints it, colour escapes around the unit name included.
        conn.sendall(
            b"[\x1b[0;32m  OK  \x1b[0m] Started \x1b[0;1;39mgreetd.service\x1b[0m"
            b" - Greeter daemon.\r\n"
        )
        time.sleep(0.8)
        conn.close()
        proc.wait(timeout=30)
    finally:
        if proc.poll() is None:
            proc.kill()
        server.close()

    phases = dict(
        line.split() for line in (run / "phases.txt").read_text().splitlines()
    )
    for expected in ("grub-booted", "installed", "kickstart-done", "greeter-unit"):
        assert expected in phases, f"{expected} not recorded: {sorted(phases)}"


def test_installed_systems_own_grub_is_not_a_loop(tmp: pathlib.Path) -> None:
    """The GRUB of the installed system must not be mistaken for another install."""
    if not hasattr(socket, "AF_UNIX"):
        print(
            "  skip test_installed_systems_own_grub_is_not_a_loop: no unix sockets here"
        )
        return

    run = tmp / "notloop"
    shutil.rmtree(run, ignore_errors=True)
    run.mkdir(parents=True)
    sock = str(run / "serial.sock")

    server = socket.socket(socket.AF_UNIX)
    server.bind(sock)
    server.listen(1)
    proc = subprocess.Popen(
        [
            sys.executable,
            str(HERE / "console.py"),
            sock,
            str(run / "serial.log"),
            str(run / "phases.txt"),
            str(run / "monitor.sock"),
        ],
        stdout=subprocess.DEVNULL,
        env={**os.environ, "ATHANOR_CONSOLE_PACE": "0.01", "ATHANOR_ISO_REPOSITORY": ISO_REPOSITORY},
    )
    try:
        conn, _ = server.accept()
        conn.settimeout(2)
        conn.sendall(b"GRUB version 2.12\r\n")
        # Let it type the boot commands, then play back the shape of a good run: the
        # install finishes, the machine restarts, and the system it wrote shows its own
        # GRUB before starting. None of that is a reinstall.
        wait_for_phase(run, "grub-booted")
        conn.sendall(b"Install finished\r\n")
        time.sleep(0.5)
        conn.sendall(b"Athanor kickstart finished\r\n")
        time.sleep(0.5)
        conn.sendall(
            b'BdsDxe: starting Boot0004 "Athanor OS" from HD(1,GPT,...)/shimx64.efi\r\n'
        )
        time.sleep(0.5)
        conn.sendall(b"GRUB version 2.12\r\n")
        time.sleep(0.5)
        conn.sendall(
            b"[\x1b[0;32m  OK  \x1b[0m] Started \x1b[0;1;39mgreetd.service\x1b[0m"
            b" - Greeter daemon.\r\n"
        )
        time.sleep(1.0)
        conn.close()
        proc.wait(timeout=30)
    finally:
        if proc.poll() is None:
            proc.kill()
        server.close()

    phases = dict(
        line.split() for line in (run / "phases.txt").read_text().splitlines()
    )
    assert "reinstall-loop" not in phases, (
        "the installed system's own GRUB was called a reinstall: " + str(sorted(phases))
    )
    assert "greeter-unit" in phases, sorted(phases)


def typed_until(conn: socket.socket, needle: bytes, timeout: float) -> bytes:
    """Everything the console types at the guest until `needle` is in it."""
    typed = b""
    deadline = time.time() + timeout
    while time.time() < deadline and needle not in typed:
        try:
            typed += conn.recv(65536)
        except socket.timeout:
            pass
    assert needle in typed, typed[-300:]
    return typed


def play_the_monitor(server: socket.socket, received: list[bytes]) -> None:
    """Answer like QEMU's monitor: a banner on connect, a prompt after every command.
    monitor.py waits on both, and a silent socket would cost its full timeouts."""
    try:
        while True:
            conn, _ = server.accept()
            with conn:
                conn.settimeout(5)
                conn.sendall(b"QEMU 9.0.0 monitor - type 'help' for more information\r\n(qemu) ")
                while True:
                    try:
                        data = conn.recv(65536)
                    except socket.timeout:
                        break
                    if not data:
                        break
                    received.append(data)
                    conn.sendall(b"\r\n(qemu) ")
    except OSError:
        return  # the server socket was closed: the test is over


def wait_for_phase(run: pathlib.Path, name: str, timeout: float = 30) -> None:
    """Block until the console under test has noted `name` in its phases file. The console
    notes a phase only after it has acted on it, so this replaces a fixed sleep with the
    event the sleep stood for."""
    deadline = time.time() + timeout
    path = run / "phases.txt"
    while time.time() < deadline:
        if path.exists() and name in (ln.split()[0] for ln in path.read_text().splitlines() if ln.strip()):
            return
        time.sleep(0.02)
    raise AssertionError(f"the console never noted {name}")


# The bytes the console typed up to the session question, for the cases that ask which one.
SESSION_TYPED: list[bytes] = []


def play_first_boot(server: socket.socket, run: pathlib.Path) -> socket.socket:
    """Play the guest from GRUB to the settings question: the installer finishes, the
    installed system offers its serial login, and each question gets its answer. Returns
    the connection with the settings question typed and not yet answered."""
    conn, _ = server.accept()
    conn.settimeout(2)
    conn.sendall(b"GRUB version 2.12\r\n")
    wait_for_phase(run, "grub-booted")  # it types the boot commands
    conn.sendall(b"Install finished\r\nAthanor kickstart finished\r\n")
    time.sleep(0.5)

    # The installed system offers its serial login; the console logs in and asks the
    # guest whether the greeter is up. Play the guest: wait for the question, answer.
    conn.sendall(b"athanor login: ")
    typed = typed_until(conn, b"PROFILE_%s", 20)
    conn.sendall(b"PROFILE_OK\r\n")
    if b"KARG_%s" not in typed:
        typed += typed_until(conn, b"KARG_%s", 20)
    conn.sendall(b"KARG_OK btrfs\r\n")
    if b"ORIGIN_%s" not in typed:
        typed += typed_until(conn, b"ORIGIN_%s", 20)
    conn.sendall(b"ORIGIN_OK ghcr.io/acme/athanor-system:stable containerPolicy\r\n")
    if b"GREETER_%s" not in typed:
        typed_until(conn, b"GREETER_%s", 20)
    conn.sendall(b"GREETER_ALIVE c5\r\n")

    # It types the password on the keyboard, one key at a time, then asks whether
    # the session came up.
    SESSION_TYPED[:] = [typed_until(conn, b"SESSION_%s", 60)]
    conn.sendall(b"SESSION_ALIVE c7\r\n")

    # It starts Settings inside that session and asks whether it stayed up. The rest of
    # the question's line is read too, so whatever comes next is typed after it.
    typed = typed_until(conn, b"SETTINGS_%s", 60)
    if b"\n" not in typed.rpartition(b"SETTINGS_%s")[2]:
        typed_until(conn, b"\n", 20)
    return conn


def test_console_logs_in_opens_settings_and_stops(tmp: pathlib.Path) -> None:
    """A steady greeter gets the password typed on the machine's keyboard, a steady
    session gets Settings started inside it, and Settings still running ends the run at
    once: the wait is what used to cost eighty minutes."""
    if not hasattr(socket, "AF_UNIX"):
        print("  skip test_console_logs_in_opens_settings_and_stops: no unix sockets")
        return

    run = tmp / "prompt"
    shutil.rmtree(run, ignore_errors=True)
    run.mkdir(parents=True)
    sock = str(run / "serial.sock")

    server = socket.socket(socket.AF_UNIX)
    server.bind(sock)
    server.listen(1)
    monitor = socket.socket(socket.AF_UNIX)
    monitor.bind(str(run / "monitor.sock"))
    monitor.listen(2)
    pressed: list[bytes] = []
    threading.Thread(target=play_the_monitor, args=(monitor, pressed), daemon=True).start()
    proc = subprocess.Popen(
        [
            sys.executable,
            str(HERE / "console.py"),
            sock,
            str(run / "serial.log"),
            str(run / "phases.txt"),
            str(run / "monitor.sock"),
        ],
        stdout=subprocess.DEVNULL,
        # The login path waits on the guest in real time; the fake guest answers at once.
        env={**os.environ, "ATHANOR_CONSOLE_PACE": "0.01", "ATHANOR_ISO_REPOSITORY": ISO_REPOSITORY},
    )
    try:
        conn = play_first_boot(server, run)
        started = time.time()
        # The three answers arrive together, the grants one first and a memory answer
        # longer than the console's tail between it and Settings', as they do from a
        # session of a dozen processes or more.
        memory = b"".join(b"MEMORY_ROW %d athanor-bar 41234 kB\r\n" % n for n in range(400))
        conn.sendall(b"GRANTS_KEPT\r\n" + memory + b"SETTINGS_ALIVE name-after:3s\r\n")
        typed_until(conn, b"--unit=athanor-iso-sentinel", 20)
        conn.sendall(b"SENTINEL_UP\r\n")
        typed_until(conn, b"loginctl lock-session", 20)
        conn.sendall(b"LOCK_LOCKED session:2 hint:yes\r\n")
        typed_until(conn, b"pam_unix(athanor-lock:auth)", 20)
        conn.sendall(b"LOCK_WRONG_OK pam:yes hint:yes\r\n")
        typed_until(conn, b"is-active athanor-lock.service", 20)
        conn.sendall(b"LOCK_UNLOCKED hint:no unit:active\r\n")
        proc.wait(timeout=40)
        waited = time.time() - started
    finally:
        if proc.poll() is None:
            proc.kill()
        server.close()
        monitor.close()

    keys = b"".join(pressed).decode().split()
    assert keys[: 2 * 9] == [
        w for key in list("collaudo") + ["ret"] for w in ("sendkey", key)
    ], keys
    wrong_seq = [w for key in list("wrong") + ["ret"] for w in ("sendkey", key)]
    unlock_seq = [w for key in list("collaudo") + ["ret"] for w in ("sendkey", key)]
    assert "".join(keys).find("".join(wrong_seq)) != -1, keys
    assert "".join(keys[2 * 9 :]).find("".join(unlock_seq)) != -1, keys
    assert keys.count("screendump") == 4, keys
    # The script shuts the machine down when this process returns, so a console that
    # lingers here is a run that lingers: exactly the eighty idle minutes this replaced.
    assert waited < 10, f"the console waited {waited:.1f}s after the answer was in"
    phases = dict(
        line.split() for line in (run / "phases.txt").read_text().splitlines()
    )
    for expected in (
        "profile-ok",
        "karg-compress-ok",
        "origin-stable-signed",
        "locale-asked",
        "greeter-alive",
        "login-sent",
        "session-alive",
        "grants-asked",
        "grants-kept",
        "settings-asked",
        "settings-alive",
        "settings-shot",
        "sentinel-asked",
        "sentinel-up",
        "sentinel-shot",
        "lock-asked",
        "lock-locked",
        "lock-wrong-sent",
        "lock-wrong-ok",
        "lock-wrong-shot",
        "lock-unlock-sent",
        "lock-unlocked",
    ):
        assert expected in phases, f"{expected} not recorded: {sorted(phases)}"
    assert "idle-timeout" not in phases, "it should not have waited out the idle window"
    import console

    assert console.SESSION_PROBE in SESSION_TYPED[0], "the strict probe is asked without HOLD"
    assert console.SESSION_PROBE_HELD not in SESSION_TYPED[0]


def test_console_logs_out_then_holds(tmp: pathlib.Path) -> None:
    """In the upgrade case (ATHANOR_CONSOLE_HOLD=1) a steady Settings ends the serial
    login, since a tty login is a session that makes Apply() ask for an administrator
    (UT6), and `ready` is written only once the getty offers its login again. From then on
    the console types nothing, keeps noting markers, a shim refusal included, and ends
    when the socket closes."""
    if not hasattr(socket, "AF_UNIX"):
        print("  skip test_console_logs_out_then_holds: no unix sockets")
        return

    run = tmp / "hold"
    shutil.rmtree(run, ignore_errors=True)
    run.mkdir(parents=True)
    sock = str(run / "serial.sock")
    server = socket.socket(socket.AF_UNIX)
    server.bind(sock)
    server.listen(1)
    monitor = socket.socket(socket.AF_UNIX)
    monitor.bind(str(run / "monitor.sock"))
    monitor.listen(2)
    threading.Thread(target=play_the_monitor, args=(monitor, []), daemon=True).start()
    proc = subprocess.Popen(
        [sys.executable, str(HERE / "console.py"), sock, str(run / "serial.log"),
         str(run / "phases.txt"), str(run / "monitor.sock")],
        stdout=subprocess.DEVNULL,
        env={**os.environ, "ATHANOR_CONSOLE_PACE": "0.01", "ATHANOR_ISO_REPOSITORY": ISO_REPOSITORY, "ATHANOR_CONSOLE_HOLD": "1"},
    )
    try:
        conn = play_first_boot(server, run)
        conn.sendall(b"SETTINGS_ALIVE name-after:3s\r\n")
        typed = typed_until(conn, b"exit", 20)
        # The console notes logged-out in the pass that types exit and clears its tail, so ready
        # cannot be written until the getty offers a login again.
        wait_for_phase(run, "logged-out")
        time.sleep(0.5)  # a settle, as after the shim refusal below
        assert not (run / "ready").exists(), "ready was written before the getty's login"
        assert proc.poll() is None, "the console ended at Settings in the upgrade case"
        conn.sendall(b"\r\nathanor login: ")
        deadline = time.time() + 20
        while not (run / "ready").exists() and time.time() < deadline:
            time.sleep(0.1)
        assert (run / "ready").exists(), "no ready after the getty's login"
        # The reboots of the upgrade, seen on the serial line only: a shim that refuses the
        # new kernel is a phase of its own.
        conn.sendall(b"\x1b[0mbad shim signature\r\n")
        wait_for_phase(run, "secure-boot-refused")
        time.sleep(0.5)  # the pass that noted it would end the run here if it ended it at all
        assert proc.poll() is None, "the console stopped holding"
        conn.settimeout(0.5)
        try:
            typed += conn.recv(65536)
        except socket.timeout:
            pass
        conn.close()
        proc.wait(timeout=20)
    finally:
        if proc.poll() is None:
            proc.kill()
        server.close()
        monitor.close()

    import console

    assert console.SESSION_PROBE_HELD in SESSION_TYPED[0], "the held probe is asked under HOLD"
    assert console.SESSION_PROBE not in SESSION_TYPED[0]
    assert typed.split() == [b"exit"], f"typed after Settings answered: {typed!r}"
    phases = dict(line.split() for line in (run / "phases.txt").read_text().splitlines())
    for expected in ("settings-alive", "ready", "secure-boot-refused", "console-closed"):
        assert expected in phases, f"{expected} not recorded: {sorted(phases)}"
    assert "idle-timeout" not in phases, sorted(phases)


def test_classify_maps_probe_output(tmp: pathlib.Path) -> None:
    """The answers of a probe run over SSH become phases through the console's own markers,
    in the `name epoch` lines verdict.py reads, under the prefix of the boot they describe."""
    proc = subprocess.run(
        [sys.executable, str(HERE / "console.py"), "--classify", "upgraded-"],
        input=b"GREETER_ALIVE 3\r\nSECUREBOOT_ENABLED\r\n", capture_output=True,
    )
    assert proc.returncode == 0, proc.stderr
    lines = proc.stdout.decode().splitlines()
    assert len(lines) == 2, lines
    for line in lines:
        assert re.fullmatch(r"upgraded-(greeter-alive|secureboot-enabled) \d+", line), lines


def test_print_probe_is_the_typed_probe(tmp: pathlib.Path) -> None:
    """The probe run over SSH is the one typed on the serial console, byte for byte."""
    sys.path.insert(0, str(HERE))
    import console

    proc = subprocess.run(
        [sys.executable, str(HERE / "console.py"), "--print-probe", "MOK"], capture_output=True
    )
    assert proc.returncode == 0 and proc.stdout == console.MOK_PROBE, proc
    proc = subprocess.run(
        [sys.executable, str(HERE / "console.py"), "--print-probe", "SESSION_HELD"], capture_output=True
    )
    assert proc.returncode == 0 and proc.stdout == console.SESSION_PROBE_HELD, proc
    for name in ("LOCK", "LOCK_WRONG", "LOCK_UNLOCK"):
        proc = subprocess.run(
            [sys.executable, str(HERE / "console.py"), "--print-probe", name], capture_output=True
        )
        assert proc.returncode == 0 and proc.stdout == getattr(console, f"{name}_PROBE"), (name, proc)
    proc = subprocess.run(
        [sys.executable, str(HERE / "console.py"), "--print-probe", "ORIGIN"], capture_output=True
    )
    assert proc.returncode == 2, "an unknown probe must be refused"


def test_karg_probe_answers_from_the_guest(tmp: pathlib.Path) -> None:
    """The question the guest is actually asked, run as a shell command.

    Everything above checks what the verdict does with an answer; this checks that the
    answer is the right one. The probe is run verbatim, with the two things it reads
    replaced: a `stat` on PATH that reports whichever root filesystem the case wants,
    and a file bind-mounted over /proc/cmdline in a private mount namespace. That needs
    unprivileged user namespaces, which is what the acceptance runner has; where they
    are unavailable the case is skipped rather than failed, as the socket cases are.

    The substring case is the point of `grep -qxF` over a token list: a command line
    carrying `ignore=rootflags=compress=zstd:1x` contains the argument and does not
    have it, and a probe that answered OK there would make the gate meaningless.
    """
    if shutil.which("unshare") is None:
        print("  skip test_karg_probe_answers_from_the_guest: no unshare here")
        return

    sys.path.insert(0, str(HERE))
    import console

    work = tmp / "probe"
    shutil.rmtree(work, ignore_errors=True)
    (work / "bin").mkdir(parents=True)
    (work / "bin" / "stat").write_text(
        '#!/bin/sh\n[ -n "$FAKE_FSTYPE" ] || exit 1\nprintf "%s\\n" "$FAKE_FSTYPE"\n'
    )
    (work / "bin" / "stat").chmod(0o755)
    (work / "probe.sh").write_bytes(console.KARG_PROBE + b"\n")

    base = "BOOT_IMAGE=/vmlinuz root=UUID=x rootflags=subvol=root rw"
    cases = (
        ("btrfs", base + " " + console.KARG_COMPRESS.decode(), "KARG_OK btrfs"),
        ("btrfs", base, "KARG_MISSING btrfs"),
        ("btrfs", base + " ignore=" + console.KARG_COMPRESS.decode() + "x",
         "KARG_MISSING btrfs"),
        ("xfs", base, "KARG_NOTBTRFS xfs"),
        ("", base, "KARG_UNREADABLE"),
    )
    for fstype, cmdline, expected in cases:
        (work / "cmdline").write_text(cmdline + "\n")
        proc = subprocess.run(
            [
                "unshare",
                "-rm",
                "sh",
                "-c",
                f"mount --bind {work}/cmdline /proc/cmdline &&"
                f' PATH={work}/bin:$PATH FAKE_FSTYPE="{fstype}" sh {work}/probe.sh',
            ],
            capture_output=True,
            text=True,
        )
        if proc.returncode != 0 and not proc.stdout:
            print(
                "  skip test_karg_probe_answers_from_the_guest:"
                f" no unprivileged namespaces here ({proc.stderr.strip()[:60]})"
            )
            return
        answer = proc.stdout.splitlines()[0]
        assert answer == expected, f"{fstype or 'unreadable'}: {answer!r} != {expected!r}"
        if "MISSING" in expected:
            assert cmdline in proc.stdout, "a missing karg must print the command line"


def test_session_probe_skips_only_absent_units(tmp: pathlib.Path) -> None:
    """The probe typed on the serial console of the upgrade case runs on the published
    :stable image, which does not ship a unit added since: a unit systemd cannot find is
    named under `absent:` and does not kill the session, while the candidate's probe (the
    one the SSH stages and the fresh install ask) still fails on it, and a unit that exists
    and is inactive is down in both."""
    sys.path.insert(0, str(HERE))
    import console

    work = tmp / "session-probe"
    shutil.rmtree(work, ignore_errors=True)
    (work / "bin").mkdir(parents=True)
    fakes = {
        "sleep": "exit 0",
        "loginctl": 'case "$1" in list-sessions) echo "c7 1000 collaudo seat0";;'
        ' show-session) echo wayland;; esac',
        "systemctl": 'shift; [ "$1" = -q ] && { shift; shift; case " $FAKE_DOWN $FAKE_GONE " in'
        ' *" $1 "*) exit 3;; esac; exit 0; }; case " $FAKE_GONE " in *" ${5} "*)'
        " echo not-found;; *) echo loaded;; esac",
    }
    for name, body in fakes.items():
        (work / "bin" / name).write_text("#!/bin/sh\n" + body + "\n")
        (work / "bin" / name).chmod(0o755)

    def answer(probe: bytes, down: str, gone: str) -> str:
        (work / "probe.sh").write_bytes(probe + b"\n")
        proc = subprocess.run(
            ["sh", str(work / "probe.sh")],
            env={**os.environ, "PATH": f"{work}/bin:{os.environ['PATH']}",
                 "FAKE_DOWN": down, "FAKE_GONE": gone},
            capture_output=True, text=True, timeout=60,
        )
        return proc.stdout.strip()

    wall = "athanor-wallpaper.service"
    bar = "athanor-bar.service"
    held, strict = console.SESSION_PROBE_HELD, console.SESSION_PROBE
    assert answer(held, "", "") == "SESSION_ALIVE c7"
    assert answer(held, "", wall) == f"SESSION_ALIVE c7 absent: {wall}"
    assert answer(strict, "", wall) == f"SESSION_DEAD c7 down: {wall}"
    assert answer(held, wall, "") == f"SESSION_DEAD c7 down: {wall}"
    assert answer(strict, wall, "") == f"SESSION_DEAD c7 down: {wall}"
    assert answer(held, bar, wall) == f"SESSION_DEAD c7 down: {bar} absent: {wall}"
    assert answer(strict, "", "") == "SESSION_ALIVE c7"
    target = "athanor-session.target"
    for probe in (held, strict):
        assert answer(probe, "", target) == f"SESSION_DEAD c7 down: {target}", probe
    assert b"2>/dev/null)\" = not-found" not in held, "a real error of show must not be hidden"


def test_session_diagnostics_lead_with_the_down_units(tmp: pathlib.Path) -> None:
    """The units the probe names as down come first in the diagnostics, status and whole
    journal, ahead of every section that caps its lines: the runs since 2026-11-22 named
    athanor-shelld.service and the `head -60` over the status of six units cut it off."""
    sys.path.insert(0, str(HERE))
    import console

    commands = console.SESSION_DIAGNOSTICS
    first = next(
        (i for i, c in enumerate(commands) if b'journalctl --user -b --no-pager -u "$u"' in c), None
    )
    assert first is not None, "no diagnostic prints the journal of a down unit"
    for command in commands[: first + 1]:
        assert b"head" not in command and b"tail" not in command, command

    work = tmp / "session-diagnostics"
    shutil.rmtree(work, ignore_errors=True)
    (work / "bin").mkdir(parents=True)
    fakes = {
        "systemctl": 'if [ "$2" = -q ]; then case " $FAKE_DOWN " in *" $4 "*) exit 3;; esac; exit 0; fi;'
        ' echo "status $3"',
        "journalctl": 'for a; do u=$a; done; echo "journal $u"',
    }
    for name, body in fakes.items():
        (work / "bin" / name).write_text("#!/bin/sh\n" + body + "\n")
        (work / "bin" / name).chmod(0o755)
    (work / "run.sh").write_bytes(commands[first] + b"\n")
    down = "athanor-shelld.service athanor-bar.service"
    proc = subprocess.run(
        ["sh", str(work / "run.sh")], capture_output=True, text=True, timeout=60,
        env={**os.environ, "PATH": f"{work}/bin:{os.environ['PATH']}", "FAKE_DOWN": down},
    )
    assert proc.returncode == 0, proc.stderr
    assert proc.stdout.split("\n")[:-1] == [
        "status athanor-bar.service", "journal athanor-bar.service",
        "status athanor-shelld.service", "journal athanor-shelld.service",
    ], proc.stdout


def test_lost_grant_fails_the_verdict(tmp: pathlib.Path) -> None:
    """A service that lost a Landlock grant keeps running with a warning, and a desktop
    whose bar, dock and launcher ran on without theirs passed Acceptance (#1490). The
    verdict names it, and a run that never asked, or could not read the journal, is not
    a pass either; the upgrade case, whose first boot is the old :stable, is not asked."""
    base = [p for p in COMPLETE if p[0] != "grants-kept"]
    # Bracketed paste puts an escape before the answer, on the same line.
    serial = b"\x1b[?2004l\rGRANTS_LOST 2\r\nMay 1 athanor_shelld: cannot confine the daemon with Landlock\r\n"
    for extra, text in (
        ([("grants-lost", 462)], "NO, 2 journal line(s)"),
        ([], "NO ANSWER"),
        ([("grants-unreadable", 462)], "NO ANSWER (grants-unreadable)"),
    ):
        code, report = verdict(tmp, base + extra, serial=serial)
        assert code != 0 and "**FAIL**" in report, report
        assert f"keep their Landlock grants: {text}" in report, report
        assert json.loads((tmp / "run" / "verdict.json").read_text())["checks"]["session-grants"] is False
    code, report = verdict(tmp, base + [("grants-kept", 462)])
    assert code == 0, report
    assert "keep their Landlock grants: grants-kept" in report, report


def test_grants_probe_answers_from_the_guest(tmp: pathlib.Path) -> None:
    """The question the guest is asked, run as a shell command against a fake journal: a
    `not granted` or a `cannot confine` line is a loss, none is a keep, and a journal that
    cannot be read, or reads empty, is neither."""
    sys.path.insert(0, str(HERE))
    import console

    work = tmp / "grants-probe"
    shutil.rmtree(work, ignore_errors=True)
    (work / "bin").mkdir(parents=True)
    (work / "bin" / "journalctl").write_text('#!/bin/sh\n[ -n "$FAKE_FAIL" ] && exit 1\nprintf "%s\\n" "$FAKE_JOURNAL"\n')
    (work / "bin" / "journalctl").chmod(0o755)
    grep = shutil.which("grep")
    (work / "bin" / "grep").write_text(f'#!/bin/sh\n[ -n "$FAKE_GREP_FAIL" ] && exit 2\nexec {grep} "$@"\n')
    (work / "bin" / "grep").chmod(0o755)
    (work / "probe.sh").write_bytes(console.GRANTS_PROBE + b"\n")

    def answer(journal: str, fail: str = "", grep_fail: str = "") -> list[str]:
        proc = subprocess.run(
            ["sh", str(work / "probe.sh")], capture_output=True, text=True, timeout=60,
            env={**os.environ, "PATH": f"{work}/bin:{os.environ['PATH']}",
                 "FAKE_JOURNAL": journal, "FAKE_FAIL": fail, "FAKE_GREP_FAIL": grep_fail},
        )
        return proc.stdout.splitlines()

    quiet = "Nov 25 athanor-bar[1]: started\nNov 25 athanor-dock[2]: started"
    refused = "athanor_bar: not granted: it fails the check"
    assert answer(quiet) == ["GRANTS_KEPT"]
    assert answer(quiet + "\n" + refused) == ["GRANTS_LOST 1", refused]
    cannot = "athanor_shelld: cannot confine the daemon with Landlock"
    assert answer(cannot + "\n" + refused)[0] == "GRANTS_LOST 2"
    assert answer(quiet, fail="1") == ["GRANTS_UNREADABLE"]
    # Unreadable as well: a journal that reads empty, as one hidden by its permissions does.
    assert answer("") == ["GRANTS_UNREADABLE"]
    # A search that fails is no answer either, not a keep.
    assert answer(quiet, grep_fail="1") == ["GRANTS_UNREADABLE"]
    # The count is every loss, though the lines shown stop at twenty.
    many = answer("\n".join([refused] * 25))
    assert many[0] == "GRANTS_LOST 25" and len(many) == 21, many
    # Sulphur's refusal of a top layer is not a lost grant.
    assert answer(quiet + "\nathanor_sulphur: a client not granted them was closed") == ["GRANTS_KEPT"]
    # A daemon that cannot apply Landlock and refuses to run is a lost grant.
    unconfined = "athanor_sessiond: Landlock cannot be applied; refusing to run unconfined"
    assert answer(quiet + "\n" + unconfined) == ["GRANTS_LOST 1", unconfined]
    # A directory refused by name is a lost grant.
    assert answer("athanor_idle: dconf's runtime directory is not granted")[0] == "GRANTS_LOST 1"
    proc = subprocess.run(
        [sys.executable, str(HERE / "console.py"), "--classify", "p-"],
        input=b"GRANTS_LOST 1\r\n", capture_output=True,
    )
    assert re.fullmatch(r"p-grants-lost \d+\n", proc.stdout.decode()), proc


def test_a_language_or_keyboard_not_saved_fails(tmp: pathlib.Path) -> None:
    """An installer without Anaconda's Localization module leaves neither file, and every
    other check passes. The upgrade case, whose ISO is the published :stable's, is not
    asked."""
    base = [p for p in COMPLETE if p[0] != "locale-saved"]
    for extra, text in (([("locale-missing", 398)], "NO (locale-missing)"), ([], "NO ANSWER")):
        code, report = verdict(tmp, base + extra)
        assert code != 0 and "**FAIL**" in report, report
        assert f"language and keyboard of the installer saved: {text}" in report, report
        assert json.loads((tmp / "run" / "verdict.json").read_text())["checks"]["locale"] is False


def test_locale_probe_answers_from_the_guest(tmp: pathlib.Path) -> None:
    """The question the guest is asked, run as a shell command on files of the test."""
    sys.path.insert(0, str(HERE))
    import console

    work = tmp / "locale-probe"
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir()
    probe = console.LOCALE_PROBE.replace(b"/etc/", str(work).encode() + b"/")
    assert probe.count(str(work).encode()) >= 2, probe

    def answer(locale: str | None, vconsole: str | None) -> list[str]:
        for name, text in (("locale.conf", locale), ("vconsole.conf", vconsole)):
            (work / name).unlink(missing_ok=True)
            if text is not None:
                (work / name).write_text(text)
        proc = subprocess.run(["sh", "-c", probe], capture_output=True, text=True, timeout=60)
        return proc.stdout.splitlines()

    # As Anaconda writes them, and as systemd-localed does.
    keymap = 'KEYMAP="us"\nFONT="eurlatgr"\nXKBLAYOUT=us\n'
    assert answer('LANG="en_US.UTF-8"\n', keymap) == ["LOCALE_SAVED"]
    assert answer("LANG=en_US.UTF-8\n", "KEYMAP=us\nXKBLAYOUT=us\n") == ["LOCALE_SAVED"]
    # The files that were found follow the answer.
    assert answer(None, None) == ["LOCALE_MISSING"]
    assert answer(None, keymap) == ["LOCALE_MISSING", *keymap.splitlines()]
    assert answer('LANG="en_US.UTF-8"\n', None) == ["LOCALE_MISSING", 'LANG="en_US.UTF-8"']
    assert answer("LANG=C.UTF-8\n", keymap)[0] == "LOCALE_MISSING"
    assert answer('LANG="en_US.UTF-8"\n', "KEYMAP=\nXKBLAYOUT=us\n")[0] == "LOCALE_MISSING"
    # The login screen reads the XKB line, which Anaconda does not write.
    assert answer('LANG="en_US.UTF-8"\n', "KEYMAP=us\n")[0] == "LOCALE_MISSING"
    # The console echoes the typed line, which must not pass for the answer.
    assert not [m for m, _ in console.MARKERS if m.startswith(b"LOCALE_") and m in console.LOCALE_PROBE]
    # The answers the probe looks for are the ones the unattended kickstart gives.
    kickstart = (HERE / "collaudo.ks").read_text().splitlines()
    assert "lang en_US.UTF-8" in kickstart and "keyboard us" in kickstart


def test_origin_missing_or_wrong_fails(tmp: pathlib.Path) -> None:
    """An installed system that follows :latest, or follows :stable without the signature
    policy, passes every other check; the verdict must fail it (UD2)."""
    for phases in (
        [p for p in COMPLETE if p[0] != "origin-stable-signed"],
        [p for p in COMPLETE if p[0] != "origin-stable-signed"] + [("origin-wrong", 397)],
    ):
        code, report = verdict(tmp, phases)
        data = json.loads((tmp / "run" / "verdict.json").read_text())
        assert code != 0 and data["checks"]["origin"] is False, data
        assert "follows :stable, signed: NO" in report, report


def test_origin_unreadable_is_not_wrong(tmp: pathlib.Path) -> None:
    """An origin the guest could not read is reported as unreadable, apart from a wrong
    one; both fail the run (issue 459)."""
    code, report = verdict(
        tmp, [p for p in COMPLETE if p[0] != "origin-stable-signed"] + [("origin-unreadable", 397)]
    )
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code != 0 and data["checks"]["origin"] is False, data
    assert "follows :stable, signed: unreadable (origin-unreadable)" in report, report


def test_origin_probe_answers_from_the_guest(tmp: pathlib.Path) -> None:
    """ORIGIN_PROBE run verbatim against a fake sysroot: /proc/cmdline and /sysroot are
    pointed at a scratch directory and `sudo` is a pass-through. `ostree=` names the
    deployment through the boot.N symlinks, as on a booted system. A signed :stable origin
    answers OK; :latest, an unverified :stable, a remote-verified :stable and the signed
    :stable of another repository answer WRONG with what they carry, and an origin with no container reference WRONG with
    `none`; an empty or missing origin, or no `ostree=`, answers UNREADABLE. Under sh and
    under bash, the guest's shell."""
    sys.path.insert(0, str(HERE))
    import console

    for bad in ("", "ghcr.io/*", "a b/c", "x;y/z", "athanor-system"):
        try:
            console.origin_probe(bad)
        except ValueError:
            continue
        raise AssertionError(f"origin_probe accepted {bad!r}")

    work = tmp / "origin"
    shutil.rmtree(work, ignore_errors=True)
    (work / "bin").mkdir(parents=True)
    (work / "bin" / "sudo").write_text('#!/bin/sh\n[ "$1" = -S ] && shift\ncat >/dev/null\nexec "$@"\n')
    (work / "bin" / "sudo").chmod(0o755)
    deploy = work / "sysroot" / "ostree" / "deploy" / "athanor" / "deploy"
    (deploy / "abc.0").mkdir(parents=True)
    # /ostree/boot.1 -> boot.1.1, and boot.1.1/<os>/<bootcsum>/<serial> -> the deployment.
    boot = work / "sysroot" / "ostree" / "boot.1.1" / "athanor" / "bc"
    boot.mkdir(parents=True)
    (boot / "0").symlink_to("../../../deploy/athanor/deploy/abc.0")
    (work / "sysroot" / "ostree" / "boot.1").symlink_to("boot.1.1")
    booted = "root=UUID=x ostree=/ostree/boot.1/athanor/bc/0 rw\n"
    probe = console.origin_probe("ghcr.io/acme/athanor-system").replace(b"/proc/cmdline", str(work / "cmdline").encode())
    probe = probe.replace(b"/sysroot", str(work / "sysroot").encode())
    (work / "probe.sh").write_bytes(probe + b"\n")

    repository = "ghcr.io/acme/athanor-system"
    other = "ghcr.io/mallory/athanor-system"
    unread = "ORIGIN_UNREADABLE /ostree/boot.1/athanor/bc/0"
    cases = tuple(
        (booted, f"[origin]\ncontainer-image-reference={ref}\n", f"ORIGIN_{answer} {ref}")
        for ref, answer in (
            (f"ostree-image-signed:docker://{repository}:stable", "OK"),
            (f"ostree-image-signed:docker://{repository}:latest", "WRONG"),
            (f"ostree-unverified-image:docker://{repository}:stable", "WRONG"),
            (f"ostree-remote-image:fedora:docker://{repository}:stable", "WRONG"),
            (f"ostree-image-signed:docker://{repository}:38546669761", "WRONG"),
            (f"ostree-image-signed:docker://{other}:stable", "WRONG"),
            (f"ostree-image-signed:docker://{repository}-nvidia:stable", "WRONG"),
            (f"ostree-image-signed:docker://x/{repository}:stable", "WRONG"),
        )
    ) + (
        (booted, "[origin]\nrefspec=x\n", "ORIGIN_WRONG none"),
        (booted, "", unread),
        (booted, None, unread),
        ("root=UUID=x rw\n", f"[origin]\ncontainer-image-reference=ostree-image-signed:docker://{repository}:stable\n", "ORIGIN_UNREADABLE none"),
    )
    for shell in ("sh", "bash"):
        for cmdline, content, expected in cases:
            (work / "cmdline").write_text(cmdline)
            origin_file = deploy / "abc.0.origin"
            origin_file.unlink(missing_ok=True)
            if content is not None:
                origin_file.write_text(content)
            proc = subprocess.run(
                [shell, str(work / "probe.sh")],
                env={**os.environ, "PATH": f"{work}/bin:{os.environ['PATH']}"},
                capture_output=True,
                text=True,
                check=False,
            )
            assert proc.stdout.strip() == expected, f"{shell} {cmdline!r} {content!r}: {proc.stdout!r} != {expected!r}"


IDS = ["sha256:" + c * 64 for c in "123"]


def test_booted_layers_are_compared(tmp: pathlib.Path) -> None:
    """The layers of the image the installed system booted, read in the guest from the
    booted commit's image config, must be those of the image the ISO was built from (issue
    402). A mismatch, no answer and BOOTED_UNREADABLE fail the verdict, with the reason; the
    manifest digest and both layer digests are recorded. A run with neither (the upgrade
    case) says it skipped the check and records `image: null`."""
    sys.path.insert(0, str(HERE))
    import verdict as verdict_module

    manifest = "sha256:" + "a" * 64
    want = verdict_module.layers_digest(IDS)
    other = verdict_module.layers_digest(IDS[::-1])
    assert want != other, "the order of the layers is part of the digest"

    def run(serial: bytes, **kwargs):
        code, report = verdict(tmp, COMPLETE, serial=serial, digest=manifest, layers=want, **kwargs)
        return code, report, json.loads((tmp / "run" / "verdict.json").read_text())

    code, report, data = run(b"echo: BOOTED_%s sha256:%s\r\nBOOTED_LAYERS " + want.encode() + b"\r\n")
    assert code == 0 and data["checks"]["booted-layers"] is True, report
    assert data["image"] == {"manifest_digest": manifest, "layers": {"expected": want, "booted": want}}, data

    code, report, data = run(b"BOOTED_LAYERS " + other.encode() + b"\r\n")
    assert code != 0 and data["checks"]["booted-layers"] is False, report
    assert f"MISMATCH, booted layers {other}, expected {want}" in report, report
    assert data["image"]["layers"]["booted"] == other, data

    for name, serial, reason in (
        ("no answer", b"console output\nBOOTED_%s sha256:%s\n", "NO ANSWER"),
        ("unreadable", b"BOOTED_UNREADABLE\r\n", "UNREADABLE"),
        ("short digest", b"BOOTED_LAYERS sha256:abc\r\n", "NO ANSWER"),
        ("garbled", b"BOOTED_LAYERS sha256:12[   2.1] kernel: x\r\n", "NO ANSWER"),
    ):
        code, report, data = run(serial)
        assert code != 0 and data["checks"]["booted-layers"] is False, (name, report)
        assert data["image"]["layers"]["booted"] is None and reason in report, (name, report)

    code, report = verdict(tmp, COMPLETE)
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code == 0 and data["image"] is None and "booted-layers" not in data["checks"], data
    assert "booted the digest the ISO was built from: skipped (upgrade case, ISO digest not known)" in report, report

    proc = subprocess.run(
        [sys.executable, str(HERE / "verdict.py"), str(tmp / "run"), "900", "0"],
        capture_output=True, text=True, env={**os.environ, "ATHANOR_ISO_DIGEST": manifest, "ATHANOR_ISO_LAYERS": ""},
    )
    assert proc.returncode == 2, "a digest without its layers is refused"


def test_booted_probe_answers_from_the_guest(tmp: pathlib.Path) -> None:
    """BOOTED_PROBE run verbatim against a fake sysroot, `sudo` a pass-through and `ostree` a
    stub that prints the image config the way `ostree show --print-metadata-key` does: as a
    single-quoted GVariant string, and as a double-quoted one with escaped quotes. The answer
    is the one line verdict.py reads; a config without layers, or no output, answers
    UNREADABLE. Under sh and bash. The host side computes the same digest as the shell
    pipeline run_iso_test.sh uses on the registry config. And run_iso_test.sh refuses a run
    without ISO_DIGEST, and one with ISO_DIGEST and UPDATE_TO."""
    sys.path.insert(0, str(HERE))
    import console
    import verdict as verdict_module

    work = tmp / "booted"
    shutil.rmtree(work, ignore_errors=True)
    (work / "bin").mkdir(parents=True)
    (work / "sysroot" / "ostree" / "deploy" / "athanor" / "deploy" / "abc.0").mkdir(parents=True)
    (work / "sudo.sh").write_text('#!/bin/sh\n[ "$1" = -S ] && shift\ncat >/dev/null\nexec "$@"\n')
    # The stub checks it is asked for the booted commit of the fake sysroot, as `ostree show` is.
    (work / "ostree.sh").write_text(
        '#!/bin/sh\n[ "$*" = "show --repo=' + str(work) + '/sysroot/ostree/repo'
        ' --print-metadata-key=ostree.container.image-config abc" ] || exit 3\ncat "$FAKE_CONFIG"\n'
    )
    for name in ("sudo", "ostree"):
        (work / "bin" / name).write_text((work / f"{name}.sh").read_text())
        (work / "bin" / name).chmod(0o755)
    probe = console.BOOTED_PROBE.replace(b"/proc/cmdline", str(work / "cmdline").encode())
    probe = probe.replace(b"/sysroot", str(work / "sysroot").encode())
    (work / "probe.sh").write_bytes(probe + b"\n")
    (work / "cmdline").write_text("root=UUID=x ostree=/ostree/deploy/athanor/deploy/abc.0 rw\n")

    config = json.dumps({"label": "it's", "rootfs": {"type": "layers", "diff_ids": IDS}, "x": "sha256:" + "f" * 64})
    quoted = "'" + config + "'"
    escaped = '"' + config.replace('"', '\\"') + '"'
    want = verdict_module.layers_digest(IDS)
    cases = (
        (quoted.replace("it's", "its"), f"BOOTED_LAYERS {want}"),
        (escaped, f"BOOTED_LAYERS {want}"),
        ("'" + json.dumps({"rootfs": {"diff_ids": []}}) + "'", "BOOTED_UNREADABLE"),
        ("", "BOOTED_UNREADABLE"),
    )
    for shell in ("sh", "bash"):
        for text, expected in cases:
            (work / "config").write_text(text)
            proc = subprocess.run(
                [shell, str(work / "probe.sh")], capture_output=True, text=True, check=False,
                env={**os.environ, "PATH": f"{work}/bin:{os.environ['PATH']}", "FAKE_CONFIG": str(work / "config")},
            )
            assert proc.stdout.strip() == expected, f"{shell} {text[:40]!r}: {proc.stdout!r}"

    # The expected side: what run_iso_test.sh computes from a registry config.
    registry = json.dumps({"rootfs": {"type": "layers", "diff_ids": IDS}})
    shell_side = subprocess.run(
        ["bash", "-c", "ids=$(jq -r '.rootfs.diff_ids[]' <<< \"$0\"); echo sha256:$(sha256sum <<< \"$ids\" | cut -d' ' -f1)", registry],
        capture_output=True, text=True, check=True,
    ).stdout.strip()
    assert shell_side == want, (shell_side, want)

    iso = tmp / "fake.iso"
    iso.write_bytes(b"")
    base = {k: v for k, v in os.environ.items() if k not in ("ISO_DIGEST", "UPDATE_TO", "UPDATE_REPOSITORY")}
    base.update(ISO_REPOSITORY=ISO_REPOSITORY, SECURE_BOOT="1")
    for extra, needle in (
        ({}, "ISO_DIGEST is not a digest"),
        ({"ISO_DIGEST": "sha256:" + "a" * 64, "UPDATE_TO": "sha256:" + "b" * 64, "UPDATE_REPOSITORY": ISO_REPOSITORY}, "exclude each other"),
    ):
        proc = subprocess.run(["bash", str(HERE / "run_iso_test.sh"), str(iso), str(tmp / "never")],
                              capture_output=True, text=True, env={**base, **extra})
        assert proc.returncode == 2 and needle in proc.stderr, (extra, proc)
        assert not (tmp / "never").exists(), "run_iso_test.sh wrote its output before refusing"


def test_mok_missing_fails(tmp: pathlib.Path) -> None:
    """A desktop on a machine whose certificate never reached MokList is a fail: the
    installer's request, its password or MokManager broke, and Secure Boot cannot hold."""
    without = [p for p in COMPLETE if p[0] != "mok-enrolled"]
    for phases in (without, without + [("mok-missing", 380)]):
        code, report = verdict(tmp, phases)
        data = json.loads((tmp / "run" / "verdict.json").read_text())
        assert code != 0 and "**FAIL**" in report, report
        assert "Secure Boot certificate enrolled: NO" in report, report
        assert data["checks"]["mok"] is False, data
    code, report = verdict(tmp, without + [("mok-cert-absent", 380)])
    assert code != 0 and "the image ships none (mok-cert-absent)" in report, report


def test_secure_boot_case_requires_enforcement(tmp: pathlib.Path) -> None:
    """With `secure-boot` the run passes only on Secure Boot enabled and enforced; shim
    validation switched off reads "SecureBoot enabled" too, and must not pass. Without it
    the state is reported and decides nothing."""
    code, report = verdict(tmp, COMPLETE + [("secureboot-enabled", 381)], 0, "secure-boot")
    assert code == 0, report
    assert "Secure Boot: secureboot-enabled (required: secureboot-enabled)" in report, report
    for state in ("secureboot-not-enforced", "secureboot-disabled"):
        code, report = verdict(tmp, COMPLETE + [(state, 381)], 0, "secure-boot")
        data = json.loads((tmp / "run" / "verdict.json").read_text())
        assert code != 0 and data["checks"]["secure-boot"] is False, (state, data)
    # Firmware without Secure Boot passes the default case and never the Secure Boot one.
    without_mok = [p for p in COMPLETE if p[0] != "mok-enrolled"] + [("mok-not-applicable", 380)]
    code, report = verdict(tmp, without_mok)
    assert code == 0 and "Secure Boot certificate enrolled: mok-not-applicable" in report, report
    code, _ = verdict(tmp, without_mok + [("secureboot-enabled", 381)], 0, "secure-boot")
    assert code != 0, "the Secure Boot case passed without the certificate enrolled"
    code, report = verdict(tmp, COMPLETE + [("secureboot-disabled", 381)])
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code == 0 and "secure-boot" not in data["checks"], data
    assert "Secure Boot: secureboot-disabled" in report, report
    proc = subprocess.run([sys.executable, str(HERE / "verdict.py"), str(tmp / "run"), "900", "0", "secure"],
                          capture_output=True, text=True)
    assert proc.returncode == 2, "an unknown case must be refused, not ignored"


# The upgrade case: the first boot passed on Secure Boot firmware, the console wrote `ready`,
# and the stages of run.sh --ci recorded the probes of both later boots.
FIRST_BOOT = COMPLETE + [("secureboot-enabled", 381), ("ready", 510)]
BOOT_PROBES = ("mok-enrolled", "secureboot-enabled", "greeter-alive", "session-alive", "settings-alive")
LOCK_BOOT_PROBES = ("lock-locked", "lock-wrong-ok", "lock-unlocked")


def upgrade_files(status="0", log="PASS  UD18 4: Apply() from the active session boots the candidate\n",
                  replace: dict[str, str] | None = None) -> dict[str, str]:
    lines = []
    for prefix in ("upgraded-", "rolled-back-"):
        for name in BOOT_PROBES:
            name = (replace or {}).get(prefix + name, prefix + name)
            lines.append(f"{name} 2000\n")
    for name in LOCK_BOOT_PROBES:
        name = (replace or {}).get("upgraded-" + name, "upgraded-" + name)
        lines.append(f"{name} 2000\n")
    files = {"upgrade-phases.txt": "".join(lines), "upgrade.log": log}
    if status is not None:
        files["upgrade-status"] = f"{status}\n"
    return files


def test_upgrade_pass(tmp: pathlib.Path) -> None:
    code, report = verdict(tmp, FIRST_BOOT, 143, "secure-boot", "upgrade", files=upgrade_files())
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code == 0 and data["pass"] is True, report
    for check in ("upgrade-stages", "upgraded-secure-boot", "rolled-back-secure-boot",
                  "upgraded-settings", "rolled-back-session", "secure-boot"):
        assert data["checks"][check] is True, (check, data)


def test_upgrade_pass_reports_its_notes(tmp: pathlib.Path) -> None:
    """A check the stages skipped on this :stable is named in the report of a pass."""
    log = "NOTE  UD18 3: the booted client predates the release attestation (#784)\nPASS  UD18 4: Apply()\n"
    code, report = verdict(tmp, FIRST_BOOT, 143, "secure-boot", "upgrade", files=upgrade_files(log=log))
    assert code == 0, report
    assert "- upgrade stages: passed; NOTE  UD18 3: the booted client predates" in report, report


def test_upgrade_missing_status_fails(tmp: pathlib.Path) -> None:
    """No upgrade-status: the console never wrote `ready`, so the stages never ran."""
    code, report = verdict(tmp, FIRST_BOOT, 143, "secure-boot", "upgrade", files=upgrade_files(status=None))
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code != 0 and data["checks"]["upgrade-stages"] is False, data
    assert "never ran" in report, report


def test_upgrade_old_deployment_fails(tmp: pathlib.Path) -> None:
    """A stage that failed is quoted from upgrade.log: the first FAIL line says which."""
    log = ("PASS  UD18 2: seeded\n"
           "FAIL  UD18 4: Apply() from the active session boots the candidate: booted sha256:old, expected sha256:new\n"
           "FAIL  a later line\n")
    code, report = verdict(tmp, FIRST_BOOT, 143, "secure-boot", "upgrade", files=upgrade_files(status="1", log=log))
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code != 0 and data["checks"]["upgrade-stages"] is False, data
    assert "booted sha256:old, expected sha256:new" in report and "a later line" not in report, report


def test_upgrade_timeout_fails(tmp: pathlib.Path) -> None:
    code, report = verdict(tmp, FIRST_BOOT, 143, "secure-boot", "upgrade", files=upgrade_files(status="124"))
    assert code != 0 and "timed out" in report, report


def test_upgrade_secure_boot_lost_fails(tmp: pathlib.Path) -> None:
    """The candidate booted with shim validation off: Secure Boot reads enabled and is not."""
    files = upgrade_files(replace={"upgraded-secureboot-enabled": "upgraded-secureboot-not-enforced"})
    code, _ = verdict(tmp, FIRST_BOOT, 143, "secure-boot", "upgrade", files=files)
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code != 0 and data["checks"]["upgraded-secure-boot"] is False, data
    assert data["checks"]["rolled-back-secure-boot"] is True, data


def test_upgrade_rollback_session_dead_fails(tmp: pathlib.Path) -> None:
    files = upgrade_files(replace={"rolled-back-session-alive": "rolled-back-session-dead"})
    code, _ = verdict(tmp, FIRST_BOOT, 143, "secure-boot", "upgrade", files=files)
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code != 0 and data["checks"]["rolled-back-session"] is False, data


def test_upgrade_shim_refusal_fails(tmp: pathlib.Path) -> None:
    """shim refusing a kernel on a reboot of the stages is a guest failure, seen on the
    held console even when the stages report nothing."""
    code, _ = verdict(tmp, FIRST_BOOT + [("secure-boot-refused", 700)], 143, "secure-boot", "upgrade",
                      files=upgrade_files())
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code != 0 and data["checks"]["no-guest-failure"] is False, data


def test_upgrade_requires_secure_boot(tmp: pathlib.Path) -> None:
    """The upgrade case is a Secure Boot case: verdict.py refuses it alone, and
    run_iso_test.sh refuses UPDATE_TO without SECURE_BOOT=1 before touching anything."""
    out = tmp / "run"
    out.mkdir(parents=True, exist_ok=True)
    proc = subprocess.run([sys.executable, str(HERE / "verdict.py"), str(out), "900", "0", "upgrade"],
                          capture_output=True, text=True)
    assert proc.returncode == 2, proc
    iso = tmp / "fake.iso"
    iso.write_bytes(b"")
    env = {k: v for k, v in os.environ.items() if k != "SECURE_BOOT"}
    env.update(ISO_REPOSITORY=ISO_REPOSITORY, UPDATE_TO="sha256:" + "a" * 64, UPDATE_REPOSITORY="ghcr.io/owner/athanor-system")
    proc = subprocess.run(["bash", str(HERE / "run_iso_test.sh"), str(iso), str(tmp / "never")],
                          capture_output=True, text=True, env=env)
    assert proc.returncode == 2 and "Secure Boot" in proc.stderr, proc
    assert not (tmp / "never").exists(), "run_iso_test.sh wrote its output before refusing"


def utf8_locale() -> str:
    """A UTF-8 locale for the shell side: where `[a-z]` follows collation, it matches more than ASCII."""
    names = subprocess.run(["locale", "-a"], capture_output=True, text=True, check=False).stdout.split()
    return "en_US.UTF-8" if "en_US.utf8" in names else "C.UTF-8"


def test_iso_repository_is_checked_before_the_boot(tmp: pathlib.Path) -> None:
    """run_iso_test.sh and console.py apply one rule to ISO_REPOSITORY (issue 462): the same
    corpus is accepted by both and refused by both, the shell under a UTF-8 locale, where a
    range such as [a-z] follows collation and lets non-ASCII letters and digits through. A
    refusal is exit 2 before anything is written; an accepted name goes on to the next check,
    which here is the missing ISO."""
    sys.path.insert(0, str(HERE))
    import console

    good = ("ghcr.io/acme/athanor-system", "localhost:5000/a/b", "r.example/a-b_c.d/athanor-system-nvidia", "0/9")
    bad = (
        "", "athanor-system", "ghcr.io/Acme/athanor-system", "ghcr.io/a b/x", "ghcr.io/*/x",
        "ghcr.io/\u00e9/x", "a/\u00e9", "\u00e9/x", "ghcr.io/\u0661/x", "ghcr.io/\uff41/x",
        "ghcr.io/acme/x\n", "ghcr.io/acme/", "/a/b", "-a/b", "a/-b", "ghcr.io:/a", "a:b/c",
    )
    gone = tmp / "missing.iso"
    for value in good + bad + (None,):
        env = {k: v for k, v in os.environ.items() if k != "ISO_REPOSITORY"}
        env["LC_ALL"] = utf8_locale()
        if value is not None:
            env["ISO_REPOSITORY"] = value
        proc = subprocess.run(["bash", str(HERE / "run_iso_test.sh"), str(gone), str(tmp / "never")],
                              capture_output=True, text=True, env=env)
        refused = "ISO_REPOSITORY is not a repository name" in proc.stderr
        assert proc.returncode == 2 and not (tmp / "never").exists(), (value, proc)
        assert refused == (value not in good), (value, proc.stderr)
        if value is not None:
            assert bool(console.REPOSITORY.fullmatch(value)) == (value in good), value


def test_upgrade_clears_the_last_runs_files(tmp: pathlib.Path) -> None:
    """A second upgrade case in the same OUTPUT_DIR starts from none of the files the stages
    leave: a stale `ready` would start the stages on the installer, a stale status would judge
    them, the phases are appended to, and a known_hosts names the last guest's host key. They
    are gone before anything on the host can fail; here the run fails after them, at the
    firmware lookup on a host without OVMF or at ssh-keygen."""
    out = tmp / "rerun"
    stale = ["ready", "upgrade-status", "upgrade-phases.txt", "acceptance-state/known_hosts"]
    for name in stale + ["kept.png"]:
        (out / name).parent.mkdir(parents=True, exist_ok=True)
        (out / name).write_text("last run\n")
    stubs = tmp / "stubs"
    stubs.mkdir(exist_ok=True)
    (stubs / "ssh-keygen").write_text("#!/bin/sh\nexit 1\n")
    (stubs / "ssh-keygen").chmod(0o755)
    iso = tmp / "fake.iso"
    iso.write_bytes(b"")
    env = dict(os.environ, SECURE_BOOT="1", ISO_REPOSITORY=ISO_REPOSITORY, UPDATE_TO="sha256:" + "a" * 64,
               UPDATE_REPOSITORY="ghcr.io/owner/athanor-system", PATH=f"{stubs}:{os.environ['PATH']}")
    proc = subprocess.run(["bash", str(HERE / "run_iso_test.sh"), str(iso), str(out)],
                          capture_output=True, text=True, env=env)
    assert proc.returncode != 0, proc
    left = [name for name in stale if (out / name).exists()]
    assert not left and not (out / "acceptance-state").exists(), (left, proc.stderr)
    assert (out / "kept.png").exists(), "run_iso_test.sh removed a file it does not own"


def test_upgrade_deadline_ends_inside_the_job(tmp: pathlib.Path) -> None:
    """run_iso_test.sh's own deadline for the upgrade case (TIMEOUT, from the script's start)
    ends inside the job's timeout-minutes, with room for the setup before the script and the
    report after it: GitHub cancelling the job would leave no verdict at all. The room is an
    estimate: about 10 minutes of setup and ISO fetch (the install job's comment), 5 of report
    and uploads, and 5 of margin."""
    job = (HERE.parents[2] / ".github/workflows/accept.yml").read_text().split("\n  upgrade-acceptance:\n", 1)[1]
    minutes = int(re.search(r"^    timeout-minutes: (\d+)$", job, re.M).group(1))
    step = re.search(r'^          TIMEOUT: "(\d+)"$', job, re.M)
    script = (HERE / "run_iso_test.sh").read_text()
    default = int(re.search(r"^if \[\[ -n \$\{UPDATE_TO:-\} \]\]; then timeout_default=(\d+); fi$", script, re.M).group(1))
    deadline = int(step.group(1)) if step else default
    assert deadline + (10 + 5 + 5) * 60 <= minutes * 60, (deadline, minutes)
    assert default <= deadline, "run_iso_test.sh's own default outlives the job"


def test_plain_case_unchanged(tmp: pathlib.Path) -> None:
    """Without `upgrade` nothing of the upgrade is read, even if its files are there."""
    code, _ = verdict(tmp, COMPLETE + [("secureboot-enabled", 381)], 0, "secure-boot",
                      files=upgrade_files(status="1"))
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code == 0, data
    assert not any("upgrade" in name or name.startswith("rolled-back") for name in data["checks"]), data


def test_console_answers_the_mok_request(tmp: pathlib.Path) -> None:
    """The password the installer shows is acknowledged with Enter, and at the first boot
    each MokManager screen gets its keys, the password typed letter by letter, in order."""
    if not hasattr(socket, "AF_UNIX"):
        print("  skip test_console_answers_the_mok_request: no unix sockets")
        return
    sys.path.insert(0, str(HERE))
    import console

    run = tmp / "mok"
    shutil.rmtree(run, ignore_errors=True)
    run.mkdir(parents=True)
    server = socket.socket(socket.AF_UNIX)
    server.bind(str(run / "serial.sock"))
    server.listen(1)
    monitor = socket.socket(socket.AF_UNIX)
    monitor.bind(str(run / "monitor.sock"))
    monitor.listen(8)
    pressed: list[bytes] = []
    threading.Thread(target=play_the_monitor, args=(monitor, pressed), daemon=True).start()
    proc = subprocess.Popen(
        [sys.executable, str(HERE / "console.py"), str(run / "serial.sock"), str(run / "serial.log"),
         str(run / "phases.txt"), str(run / "monitor.sock")],
        stdout=subprocess.DEVNULL,
        env={**os.environ, "ATHANOR_CONSOLE_PACE": "0.01", "ATHANOR_ISO_REPOSITORY": ISO_REPOSITORY},
    )

    def keys() -> list[str]:
        return [w for w in b"".join(pressed).decode().split() if w != "sendkey"]

    def wait_for_keys(count: int) -> None:
        # monitor.py pauses 1.5 s on each key, scaled by the console's pace.
        deadline = time.time() + 60
        while len(keys()) < count and time.time() < deadline:
            time.sleep(0.1)
        assert len(keys()) >= count, keys()

    try:
        conn, _ = server.accept()
        conn.settimeout(2)
        # The installer's page, with the colour escapes a terminal may add.
        conn.sendall(b"\x1b[1m    One-time password: bcde fghj\x1b[0m knpr stuv\r\n")
        wait_for_keys(1)
        # The rest of the page names MokManager's screens: no key may answer it.
        conn.sendall(b"  1. Choose Enroll MOK, then Continue, then Yes.\r\n"
                     b"press one, choose Enroll key from disk, then the EFI partition\r\n")
        time.sleep(1)
        assert keys() == ["ret"], f"the installer's page was answered as MokManager: {keys()}"
        conn.sendall(b"Install finished\r\nAthanor kickstart finished\r\n")
        # MokManager, screen by screen, each drawn only after the previous answer.
        expected = ["ret"]
        for needle, step_keys in console.MOK_MANAGER_STEPS:
            conn.sendall(b"\x1b[2J\x1b[1;1H" + needle + b"\r\n")
            if needle == b"Password:":
                step_keys = (*"bcdefghjknprstuv", *step_keys)
            expected += step_keys
            wait_for_keys(len(expected))
        time.sleep(0.5)
        conn.close()
        proc.wait(timeout=30)
    finally:
        if proc.poll() is None:
            proc.kill()
        server.close()
        monitor.close()

    assert keys() == expected, keys()
    phases = dict(line.split() for line in (run / "phases.txt").read_text().splitlines())
    for name in ("mok-password-shown", "mokmanager-shown", "mok-confirmed"):
        assert name in phases, f"{name} not recorded: {sorted(phases)}"


def test_pace_accepts_only_a_finite_number_above_zero(tmp: pathlib.Path) -> None:
    sys.path.insert(0, str(HERE))
    import pace

    assert pace.parse("1") == 1.0 and pace.parse("0.01") == 0.01
    for bad in ("0", "-1", "nan", "inf", "-inf", "", "fast"):
        try:
            pace.parse(bad)
        except ValueError as error:
            assert "ATHANOR_CONSOLE_PACE" in str(error), error
        else:
            raise AssertionError(f"pace {bad!r} was accepted")


def test_mok_probe_answers_from_the_guest(tmp: pathlib.Path) -> None:
    """The question the guest is asked, run as a shell command against a mokutil stub:
    the SHA-256 of an exported key decides MOK_*, whatever its subject says, an image
    without the certificate is CERT_ABSENT, and only the exact "SecureBoot enabled" is
    ENABLED."""
    sys.path.insert(0, str(HERE))
    import console

    work = tmp / "mokprobe"
    shutil.rmtree(work, ignore_errors=True)
    (work / "bin").mkdir(parents=True)
    (work / "efivars").mkdir()
    variable = work / "efivars" / "SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c"
    # As mokutil --export does: each key in MokList as MOK-NNNN.der in the current directory.
    (work / "bin" / "mokutil").write_text(
        '#!/bin/sh\ncase $1 in --export) [ -n "$FAKE_DER" ] || exit 1;'
        ' printf "%s" "$FAKE_DER" > MOK-0001.der; printf "%s" other > MOK-0002.der;;'
        ' --sb-state) printf "%s\\n" "$FAKE_SB";; esac\n'
    )
    (work / "bin" / "mokutil").chmod(0o755)
    pin = (HERE.parents[2] / "system" / "secureboot-pin.sha256").read_text().split()[0]
    assert console.MOK_CERTIFICATE_SHA256 == pin.encode(), "the probe must use the pin"
    certificate = work / "athanor-secureboot.der"
    probe = (
        console.MOK_PROBE.replace(b"/sys/firmware/efi/efivars/", f"{work}/efivars/".encode())
        .replace(b"/usr/share/athanor/secureboot/athanor-secureboot.der", str(certificate).encode())
        .replace(pin.encode(), hashlib.sha256(b"athanor").hexdigest().encode())
    )
    assert probe.count(str(work).encode()) == 2, "the probe no longer reads both paths"
    assert pin.encode() not in probe, "the probe no longer compares the pinned SHA-256"
    (work / "probe.sh").write_bytes(probe + b"\n")
    cases = (
        ("athanor", "SecureBoot enabled", ["MOK_ENROLLED", "SECUREBOOT_ENABLED"]),
        ("athanor-like", "SecureBoot disabled", ["MOK_MISSING", "SECUREBOOT_DISABLED"]),
        ("", "SecureBoot enabled", ["MOK_MISSING", "SECUREBOOT_ENABLED"]),
        ("athanor", "SecureBoot enabled\nSecureBoot validation is disabled in shim",
         ["MOK_ENROLLED", "SECUREBOOT_NOT_ENFORCED"]),
        ("", "This system doesn't support Secure Boot", ["MOK_NOT_APPLICABLE", "SECUREBOOT_DISABLED"]),
        ("athanor", "SecureBoot enabled", ["MOK_CERT_ABSENT", "SECUREBOOT_ENABLED"]),
    )
    for der, state, expected in cases:
        if expected[0] == "MOK_NOT_APPLICABLE":
            variable.unlink(missing_ok=True)
        else:
            variable.write_bytes(b"\x06\x00\x00\x00\x01")
        if expected[0] == "MOK_CERT_ABSENT":
            certificate.unlink(missing_ok=True)
        else:
            certificate.write_bytes(b"certificate")
        proc = subprocess.run(
            ["sh", str(work / "probe.sh")], capture_output=True, text=True,
            env={**os.environ, "PATH": f"{work}/bin:{os.environ['PATH']}", "FAKE_DER": der, "FAKE_SB": state},
        )
        assert proc.stdout.split() == expected, (der, state, proc.stdout, proc.stderr)


def test_lock_failures_fail_verdict(tmp: pathlib.Path) -> None:
    """Each lock check is named in verdict.md and fails the run when missing or failed."""
    for drop, failure_phase, check_key, needle in (
        ("lock-locked", "lock-failed", "lock-locked", "session lock (loginctl lock-session): NO (lock-failed)"),
        ("lock-wrong-ok", "lock-wrong-failed", "lock-wrong-pam", "wrong password rejected (PAM + LockedHint): NO (lock-wrong-failed)"),
        ("lock-unlocked", "lock-unlock-failed", "lock-unlocked", "unlock with password (sendkey + LockedHint): NO (lock-unlock-failed)"),
    ):
        phases = [p for p in COMPLETE if p[0] != drop] + [(failure_phase, 535)]
        code, report = verdict(tmp, phases)
        data = json.loads((tmp / "run" / "verdict.json").read_text())
        assert code != 0, f"{failure_phase} must fail verdict"
        assert "**FAIL**" in report, report
        assert needle in report, report
        assert data["checks"][check_key] is False, data


def test_lock_probes_do_not_self_match(_tmp: pathlib.Path) -> None:
    """The serial echo of the lock probes must not match console.py's MARKERS."""
    import console

    for probe in (
        console.SENTINEL_PROBE,
        console.LOCK_PROBE,
        console.LOCK_WRONG_PROBE,
        console.LOCK_UNLOCK_PROBE,
        *console.LOCK_DIAGNOSTICS,
    ):
        assert console.phases_in(probe) == [], (probe, console.phases_in(probe))
    # The sentinel probe carries the client whole: it must fit a tty line (memory_case.MAX_COMMAND).
    assert len(b"   " + console.SENTINEL_PROBE) < 4095, len(console.SENTINEL_PROBE)


def test_lock_probes_answer_from_the_guest(tmp: pathlib.Path) -> None:
    """The gate, the lock and the unlock probes run in a shell against fake stat, systemctl,
    loginctl and journalctl: an image without the lock's preset answers LOCK_ABSENT; one with
    it and the lock not enabled, or whose preset cannot be read, answers LOCK_FAILED; one with
    it enabled locks, keeps the time for the wrong-password probe in the runtime directory, and
    unlocks."""
    import console

    work = tmp / "lockprobe"
    shutil.rmtree(work, ignore_errors=True)
    (work / "bin").mkdir(parents=True)
    (work / "run").mkdir()
    fakes = {
        "stat": 'case "$FAKE_PRESET" in present) echo "regular file";;'
                ' absent) echo "stat: cannot statx \'$3\': No such file or directory" >&2; exit 1;;'
                ' *) echo "stat: cannot statx \'$3\': Permission denied" >&2; exit 1;; esac',
        "systemctl": 'case "$*" in *is-enabled*) echo "$FAKE_ENABLED";; *is-active*) echo active;; esac',
        "loginctl": 'case "$1" in list-sessions) echo "c2 1000 collaudo seat0 tty2";;'
                    ' show-session) cat "$FAKE_HINT";; lock-session) echo yes > "$FAKE_HINT";; esac',
        "journalctl": "echo 'athanor-lock: locked, the compositor shows the lock surfaces alone'",
        "date": "echo 1700000000",
    }
    for name, body in fakes.items():
        path = work / "bin" / name
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)

    def run(probe: bytes, enabled: str, preset: str = "present") -> str:
        proc = subprocess.run(
            ["sh", "-c", probe.decode()], capture_output=True, text=True, timeout=60,
            env={**os.environ, "PATH": f"{work}/bin:{os.environ['PATH']}", "FAKE_ENABLED": enabled,
                 "FAKE_PRESET": preset,
                 "FAKE_HINT": str(work / "hint"), "XDG_RUNTIME_DIR": str(work / "run")},
        )
        return proc.stdout + proc.stderr

    (work / "hint").write_text("no\n")
    for probe in (console.SENTINEL_PROBE, console.LOCK_PROBE):
        for preset, enabled, phase in (
            ("absent", "disabled", "lock-absent"),
            ("present", "disabled", "lock-failed"),
            ("present", "", "lock-failed"),
            ("unreadable", "enabled", "lock-failed"),
        ):
            out = run(probe, enabled, preset)
            assert console.phases_in(out.encode()) == [phase], (preset, enabled, out)
            assert (work / "hint").read_text() == "no\n", "a lock the gate refused must not be asked"
    out = run(console.LOCK_PROBE, "enabled")
    assert console.phases_in(out.encode()) == ["lock-locked"], out
    assert (work / "run" / "athanor-iso-lock-since").read_text() == "1700000000\n"
    (work / "hint").write_text("no\n")
    out = run(console.LOCK_UNLOCK_PROBE, "enabled")
    assert console.phases_in(out.encode()) == ["lock-unlocked"], out


def test_lock_absent_is_not_applicable(tmp: pathlib.Path) -> None:
    """An image built before the switch, without the lock's preset, answers lock-absent: the
    run ends there and passes without the lock checks, which the report says do not apply. With
    the preset and the lock not enabled the gate answers lock-failed, which fails the run."""
    import console

    assert "lock-absent" in console.DECIDED
    lock_phases = {"sentinel-up", "lock-locked", "lock-wrong-ok", "lock-unlocked"}
    phases = [p for p in COMPLETE if p[0] not in lock_phases] + [("lock-absent", 505)]
    code, report = verdict(tmp, phases, shots={})
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code == 0 and data["pass"] is True, report
    assert "session lock stage: not applicable" in report, report
    assert not {"lock-locked", "lock-wrong-pam", "lock-unlocked", "lock-sentinel"} & set(data["checks"]), data
    phases = [p for p in COMPLETE if p[0] not in lock_phases] + [("lock-failed", 505)]
    code, report = verdict(tmp, phases, shots={})
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code != 0 and data["checks"]["lock-locked"] is False, report
    assert "session lock (loginctl lock-session): NO (lock-failed)" in report, report


def test_sentinel_is_judged_on_the_screendumps(tmp: pathlib.Path) -> None:
    """The sentinel must cover a tenth of the screen before the lock, and no pixel of it may
    show while locked; a missing screendump or no window fails the run."""
    black = bytes(3)
    for shots, phases, needle in (
        ({**GOOD_SHOTS, "screen-lock-wrong.ppm": ppm([black] * 15 + [SENTINEL_PIXEL])}, COMPLETE,
         "NO, 1 pixels of the sentinel while locked"),
        ({**GOOD_SHOTS, "screen-sentinel.ppm": ppm([black] * 15 + [SENTINEL_PIXEL])}, COMPLETE,
         "NO, the window covered 1 of 16 pixels before the lock"),
        ({"screen-sentinel.ppm": GOOD_SHOTS["screen-sentinel.ppm"]}, COMPLETE, "NO, a screendump is missing"),
        (GOOD_SHOTS, [p for p in COMPLETE if p[0] != "sentinel-up"] + [("sentinel-failed", 505)],
         "NO (sentinel-failed)"),
    ):
        code, report = verdict(tmp, phases, shots=shots)
        data = json.loads((tmp / "run" / "verdict.json").read_text())
        assert code != 0 and data["checks"]["lock-sentinel"] is False, report
        assert needle in report, report


def test_upgrade_candidate_lock_stage(tmp: pathlib.Path) -> None:
    """The candidate must pass the lock stage over SSH, unless it ships no lock preset
    (lock-absent); a gate that finds the preset with the lock not enabled, or cannot read it,
    answers lock-failed, which fails it. The boot after GoBack() is not asked."""
    files = upgrade_files(replace={"upgraded-lock-unlocked": "upgraded-lock-unlock-failed"})
    code, report = verdict(tmp, FIRST_BOOT, 143, "secure-boot", "upgrade", files=files)
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code != 0 and data["checks"]["upgraded-lock-unlock"] is False, report
    assert "rolled-back-lock" not in data["checks"], data
    files = upgrade_files()
    files["upgrade-phases.txt"] = "".join(
        line for line in files["upgrade-phases.txt"].splitlines(keepends=True) if "-lock-" not in line
    ) + "upgraded-lock-absent 2000\n"
    code, report = verdict(tmp, FIRST_BOOT, 143, "secure-boot", "upgrade", files=files)
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code == 0 and "upgraded-lock" not in data["checks"], report
    assert "the lock stage does not apply" in report, report
    files = upgrade_files(replace={"upgraded-lock-locked": "upgraded-lock-failed"})
    files["upgrade-phases.txt"] = "".join(
        line for line in files["upgrade-phases.txt"].splitlines(keepends=True)
        if not line.startswith(("upgraded-lock-wrong", "upgraded-lock-unlock"))
    )
    code, report = verdict(tmp, FIRST_BOOT, 143, "secure-boot", "upgrade", files=files)
    data = json.loads((tmp / "run" / "verdict.json").read_text())
    assert code != 0 and data["checks"]["upgraded-lock"] is False, report
    assert "the lock stage does not apply" not in report, report


def test_sentinel_window_draws_the_sentinel(tmp: pathlib.Path) -> None:
    """sentinel_window.py against a fake compositor: it binds the three globals, asks for a
    full-screen toplevel, acks the configure, and attaches a buffer of the configured size whose
    every pixel is the sentinel, XRGB8888 in memory; it ends when the connection closes."""
    if not hasattr(socket, "AF_UNIX") or not hasattr(os, "memfd_create"):
        print("  skip test_sentinel_window_draws_the_sentinel: no unix sockets or memfd")
        return
    run = tmp / "wayland"
    shutil.rmtree(run, ignore_errors=True)
    run.mkdir(parents=True)
    server = socket.socket(socket.AF_UNIX)
    server.bind(str(run / "wayland-9"))
    server.listen(1)
    proc = subprocess.Popen(
        [sys.executable, "-I", str(HERE / "sentinel_window.py")],
        env={**os.environ, "XDG_RUNTIME_DIR": str(run), "WAYLAND_DISPLAY": "wayland-9"},
        stderr=subprocess.PIPE,
    )
    conn, _ = server.accept()
    conn.settimeout(10)
    pending, fds, requests = b"", [], []

    def u32(*values: int) -> bytes:
        return struct.pack(f"<{len(values)}I", *values)

    def event(obj: int, opcode: int, payload: bytes = b"") -> None:
        conn.sendall(u32(obj, ((8 + len(payload)) << 16) | opcode) + payload)

    def text(value: str) -> bytes:
        data = value.encode() + b"\0"
        return u32(len(data)) + data + b"\0" * (-len(data) % 4)

    def request(obj_op: tuple[int, int] | None = None, ids: dict | None = None) -> tuple[int, int, bytes]:
        nonlocal pending
        while True:
            if len(pending) >= 8:
                obj, word = struct.unpack_from("<II", pending)
                if len(pending) >= word >> 16:
                    payload = pending[8 : word >> 16]
                    pending = pending[word >> 16 :]
                    requests.append((obj, word & 0xFFFF, payload))
                    return obj, word & 0xFFFF, payload
            data, got, _, _ = socket.recv_fds(conn, 65536, 4)
            assert data, f"the client closed the connection: {requests}"
            pending += data
            fds.extend(got)

    try:
        assert request()[:2] == (1, 1)  # get_registry
        registry = struct.unpack("<I", requests[-1][2])[0]
        assert request()[:2] == (1, 0)  # sync
        done = struct.unpack("<I", requests[-1][2])[0]
        for name, interface, version in ((1, "wl_compositor", 6), (2, "wl_shm", 1), (3, "xdg_wm_base", 5)):
            event(registry, 0, u32(name) + text(interface) + u32(version))
        event(done, 0, u32(0))
        bound = {}
        while len(bound) < 3:
            obj, opcode, payload = request()
            assert (obj, opcode) == (registry, 0), requests
            name = struct.unpack_from("<I", payload)[0]
            bound[name] = struct.unpack_from("<I", payload, len(payload) - 4)[0]
            version = struct.unpack_from("<I", payload, len(payload) - 8)[0]
            assert version == {1: 4, 2: 1, 3: 1}[name], (name, version)
        obj, opcode, payload = request()
        assert (obj, opcode) == (bound[1], 0), requests  # create_surface
        surface = struct.unpack("<I", payload)[0]
        obj, opcode, payload = request()
        assert (obj, opcode) == (bound[3], 2), requests  # get_xdg_surface
        xdg_surface = struct.unpack_from("<I", payload)[0]
        obj, opcode, payload = request()
        assert (obj, opcode) == (xdg_surface, 1), requests  # get_toplevel
        toplevel = struct.unpack("<I", payload)[0]
        seen = set()
        while (surface, 6) not in seen:
            obj, opcode, _ = request()
            seen.add((obj, opcode))
        assert (toplevel, 11) in seen, requests  # set_fullscreen
        event(toplevel, 0, u32(6, 4) + u32(0))  # configure 6 by 4, no states
        event(xdg_surface, 0, u32(77))
        assert request() == (xdg_surface, 4, u32(77)), requests  # ack_configure
        obj, opcode, payload = request()
        assert (obj, opcode) == (bound[2], 0) and fds, requests  # create_pool, with its fd
        pool, size = struct.unpack("<II", payload)
        assert size == 6 * 4 * 4, size
        with os.fdopen(fds[0], "rb") as memory:
            assert memory.read() == bytes((0x5A, 0xEB, 0x12, 0xFF)) * 24
        obj, opcode, payload = request()
        assert (obj, opcode) == (pool, 0), requests  # create_buffer
        buffer, offset, width, height, stride, fmt = struct.unpack("<IiiiiI", payload)
        assert (offset, width, height, stride, fmt) == (0, 6, 4, 24, 1), payload
        later = [request()[:2] for _ in range(4)]
        assert later == [(pool, 1), (surface, 1), (surface, 9), (surface, 6)], later
        event(bound[3], 0, u32(5))  # ping
        assert request() == (bound[3], 3, u32(5)), requests  # pong
    finally:
        conn.close()
        server.close()
    assert proc.wait(timeout=10) == 0, proc.stderr.read()


def main() -> int:
    with tempfile.TemporaryDirectory() as name:
        tmp = pathlib.Path(name)
        for test in (
            test_pass,
            test_verdict_json_on_pass,
            test_verdict_json_on_guest_failure,
            test_greeter_without_session_fails,
            test_session_without_settings_fails,
            test_profile_drift_fails,
            test_profile_unreadable_fails,
            test_karg_missing_fails,
            test_karg_unreadable_fails,
            test_karg_not_applicable_passes,
            test_karg_probe_answers_from_the_guest,
            test_session_probe_skips_only_absent_units,
            test_session_diagnostics_lead_with_the_down_units,
            test_lost_grant_fails_the_verdict,
            test_grants_probe_answers_from_the_guest,
            test_a_language_or_keyboard_not_saved_fails,
            test_locale_probe_answers_from_the_guest,
            test_origin_missing_or_wrong_fails,
            test_origin_unreadable_is_not_wrong,
            test_origin_probe_answers_from_the_guest,
            test_iso_repository_is_checked_before_the_boot,
            test_greetd_starting_is_not_a_greeter,
            test_installed_but_no_greeter,
            test_text_login_is_not_a_greeter,
            test_panic_fails_despite_markers,
            test_reinstall_loop_fails,
            test_nothing_recorded,
            test_screenshot_keeps_the_pixels,
            test_console_boots_our_kickstart,
            test_installed_systems_own_grub_is_not_a_loop,
            test_console_logs_in_opens_settings_and_stops,
            test_console_logs_out_then_holds,
            test_classify_maps_probe_output,
            test_print_probe_is_the_typed_probe,
            test_upgrade_pass,
            test_upgrade_pass_reports_its_notes,
            test_upgrade_missing_status_fails,
            test_upgrade_old_deployment_fails,
            test_upgrade_timeout_fails,
            test_upgrade_secure_boot_lost_fails,
            test_upgrade_rollback_session_dead_fails,
            test_upgrade_shim_refusal_fails,
            test_upgrade_requires_secure_boot,
            test_upgrade_clears_the_last_runs_files,
            test_upgrade_deadline_ends_inside_the_job,
            test_plain_case_unchanged,
            test_booted_layers_are_compared,
            test_booted_probe_answers_from_the_guest,
            test_mok_missing_fails,
            test_secure_boot_case_requires_enforcement,
            test_console_answers_the_mok_request,
            test_mok_probe_answers_from_the_guest,
            test_pace_accepts_only_a_finite_number_above_zero,
            test_lock_failures_fail_verdict,
            test_lock_probes_do_not_self_match,
            test_lock_probes_answer_from_the_guest,
            test_lock_absent_is_not_applicable,
            test_sentinel_is_judged_on_the_screendumps,
            test_upgrade_candidate_lock_stage,
            test_sentinel_window_draws_the_sentinel,
        ):
            test(tmp)
            print(f"  ok  {test.__name__}")
    print("all checks passed")
    return 0


# The CI run's trust environment must not reach the scripts under test (#1257).
import os as _os  # noqa: E402
from unittest import mock as _mock  # noqa: E402

TRUST_ENV = ("GITHUB_BASE_REF", "GITHUB_REF", "GITHUB_REPOSITORY", "GITHUB_SERVER_URL", "TIER_TRUSTED_REFS",
             "GITHUB_ACTIONS", "GH_TOKEN", "GITHUB_TOKEN", "GITHUB_HEAD_REF", "GITHUB_REPOSITORY_OWNER")
_environ = _mock.patch.dict(_os.environ)


def setUpModule():
    _environ.start()
    for name in TRUST_ENV:
        _os.environ.pop(name, None)


def tearDownModule():
    _environ.stop()


if __name__ == "__main__":
    raise SystemExit(main())
