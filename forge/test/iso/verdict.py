#!/usr/bin/env python3
"""Turns what the run recorded into a pass or a fail, and into something readable.

Usage: verdict.py OUTPUT_DIR GREETER_WAIT QEMU_STATUS [secure-boot [upgrade]]

Reads phases.txt, written by console.py, and the console log beside it. Prints a report
on stdout, writes the same report to OUTPUT_DIR/verdict.md for the job summary, and
exits non-zero when the run did not reach a desktop session.

Nine things have to be true for a pass, and they are checked separately so a failure
says which part broke:

  installed        the ISO's own kickstart finished, so ostreecontainer wrote the image
  kickstart-done   our additions ran too, so the disk has an account on it
  profile          athanor-profile-check reports the installed system's kernel profile holds
                   (fails on drift, and fails if the profile itself could not be read)
  karg             the compression argument the installer's %post sets on a btrfs root is
                   on the command line the system booted with -- or the root is not btrfs,
                   where the installer sets nothing and there is nothing to find
  origin           the installed system follows <repository>:stable with the signature
                   policy enforced, the reference every later update starts from (UD2)
  locale           /etc/locale.conf and /etc/vconsole.conf hold the language and the
                   keyboard the kickstart gave the installer (not asked with `upgrade`,
                   whose ISO is the published :stable's)
  greeter          the installed system reports a greeter session alive and steady
  session          after the password is typed at that greeter, the account's own
                   desktop session is alive and steady, panel and wallpaper included
  settings         the settings application, started inside that session, is still
                   running twenty seconds later

On an image that ships athanor-lock's user preset (LP18 step 3), four more, which an image
without it, built before the switch, answers lock-absent to, and which then do not apply; with
the preset, a lock that is not enabled fails lock-locked:

  lock-locked      `loginctl lock-session` sets LockedHint and the lock logs its locked line
  lock-wrong-pam   a wrong password typed on the keyboard fails in PAM, the session kept locked
  lock-unlocked    the account's password unlocks it after the 2 s hold
  lock-sentinel    a full-screen window of a sentinel colour covers the screen before the
                   lock, and the screendump taken while locked holds no pixel of it

The Secure Boot enrolment the installer requests (doc_kernel_profile.md section 4) is one
more, checked the same way:

  mok              the installed system finds the Athanor certificate in MokList, so the
                   installer's request reached MokManager, the one-time password it
                   showed was accepted there, and shim enrolled the key; on firmware
                   without Secure Boot the installer requests nothing, and the guest
                   says so (mok-not-applicable); an image without the certificate fails
                   (mok-cert-absent)

and with `secure-boot`, the case run_iso_test.sh runs with SECURE_BOOT=1 on Secure Boot
firmware, a last one:

  secure-boot      the installed system reports Secure Boot enabled and enforced, so shim
                   accepted the Azoth kernel against the certificate just enrolled

and with `upgrade` after it, the upgrade case of doc_update_delivery.md UD18 that
run_iso_test.sh runs with UPDATE_TO, the stages of scripts/devvm/acceptance/run.sh --ci and
the two boots they lead to, judged from upgrade-status, upgrade.log and upgrade-phases.txt:

  upgrade-stages   every stage passed: seed, upgrade, check, goback, check-back
  upgraded-*       on the candidate: greeter, session, settings, mok and secure-boot, as
                   above, from the same probes run over SSH, and lock, lock-wrong and
                   lock-unlock unless it answers lock-absent; no screendump is taken over
                   SSH, so the sentinel is judged in the install cases alone
  rolled-back-*    the same five after GoBack(), on the deployment the machine came from

The greeter is recognised from the console rather than from a screenshot, because a
screenshot cannot tell a drawn greeter from a wallpaper. The screenshots are still kept
and published: an automated check says the session started, a person looking at the
picture says it started *correctly*, and the second question is not one this script can
answer.
"""

import hashlib
import json
import os
import pathlib
import re
import sys

from screenshots import read_ppm
from sentinel_window import SENTINEL as SENTINEL_RGB

# A serial getty is not a greeter, and neither is greetd starting. The getty comes up on
# the way to graphical.target and says nothing about the session (run 34259567237), and
# "Started greetd.service" was on the console of run 34384585109 while the greeter it had
# started was aborting three seconds in, three times, until the start limit. Both stay
# recorded because they place a failure; neither settles a pass. What does is the guest's
# own report, GREETER_ALIVE in console.py: a greeter-class session still there, with the
# shell inside it, after it has had time to die.
GREETER_SIGNALS = ("greeter-alive",)
# The same, one step on: SESSION_ALIVE is the guest's report of the account's desktop
# session still there, its units all active, after logging in at the greeter.
SESSION_SIGNALS = ("session-alive",)
# And one more: SETTINGS_ALIVE is the guest's report of the settings application, started
# inside that session, still running after it has had time to open or to die.
SETTINGS_SIGNALS = ("settings-alive",)
# And the lock acceptance stage (doc_lock_and_prompts.md LP18): locking with loginctl,
# rejecting a wrong password via QEMU sendkey against real PAM with LockedHint true, and
# unlocking with the guest's password after the 2 s hold with LockedHint false.
LOCK_LOCKED_SIGNALS = ("lock-locked",)
LOCK_WRONG_SIGNALS = ("lock-wrong-ok",)
LOCK_UNLOCKED_SIGNALS = ("lock-unlocked",)
# An image without the lock's user preset, built before LP18 step 3, answers lock-absent and
# the stage does not apply to it; with the preset, a lock not enabled is lock-failed (console.py,
# LOCK_GATE). On one that does, the sentinel window
# (sentinel_window.py) must cover at least SENTINEL_SHARE of the screendump taken before the
# lock, so that the one taken while locked, which must hold none of its colour, means something.
LOCK_ABSENT = "lock-absent"
SENTINEL = bytes(SENTINEL_RGB)
SENTINEL_SHARE = 0.10
# And GRANTS_KEPT, the guest's report that the session's user journal holds no line of a
# service that lost a Landlock grant or could not confine itself. GRANTS_LOST fails the run
# by leaving this unset, and the report names it. Not asked in the upgrade case, whose first
# boot is the published :stable.
GRANTS_SIGNALS = ("grants-kept",)
# Not anchored to a line start: a console with bracketed paste puts an escape before it.
GRANTS_LOST = re.compile(rb"GRANTS_LOST (\d+)")
# And LOCALE_SAVED, that the language and the keyboard of the installer were saved.
LOCALE_SIGNALS = ("locale-saved",)
# And the kernel profile: PROFILE_OK is the guest's report that athanor-profile-check found
# every setting of its role combination's profile in force (doc_kernel_profile.md,
# section 12 item 3). PROFILE_DRIFT fails the run by leaving this unset.
PROFILE_SIGNALS = ("profile-ok",)
# And the btrfs compression argument: KARG_OK is the guest's report that it found
# rootflags=compress=zstd:1 on the command line it booted with, and KARG_NOTBTRFS its
# report that its root is not btrfs, so the installer set nothing and there is nothing to
# find. Both settle the question; KARG_MISSING and KARG_UNREADABLE fail the run by
# leaving this unset. Without this line the gate cannot tell a root mounted with
# compression from one mounted without it -- the desktop comes up either way.
KARG_SIGNALS = ("karg-compress-ok", "karg-compress-not-applicable")
# And the image the system follows: ORIGIN_OK is the guest's report that the booted
# deployment's origin is <repository>:stable verified by containers-policy.json (UD2,
# ADR-0114). ORIGIN_WRONG, and ORIGIN_UNREADABLE (no origin file read; reported apart),
# fail the run by leaving this unset: an installed system on :latest, or on an
# unverified reference, passes every other check and updates from the wrong place.
ORIGIN_SIGNALS = ("origin-stable-signed",)
# "reinstall-loop" is not a crash but it is a failure, and a distinctive one: the machine
# booted the installer again instead of the system it had just written, so the run says
# nothing about first boot no matter how long it is left going.
# secure-boot-refused: shim refused a kernel or GRUB it was asked to load (console.py).
FAILURE_SIGNALS = ("panic", "emergency", "reinstall-loop", "secure-boot-refused")
# MOK_ENROLLED in console.py: the certificate is in MokList. MOK_NOT_APPLICABLE: firmware
# without Secure Boot, not accepted in the Secure Boot case. MOK_MISSING and
# MOK_CERT_ABSENT (an image without the certificate, which an ISO built from this tree
# must carry) fail the run by leaving this unset.
MOK_SIGNALS = ("mok-enrolled", "mok-not-applicable")
# The guest's Secure Boot state, required to be enabled only in the Secure Boot case.
SECUREBOOT_SIGNALS = ("secureboot-enabled", "secureboot-not-enforced", "secureboot-disabled")
# What each boot of the upgrade case must report, under its prefix in upgrade-phases.txt.
BOOT_CHECKS = (
    ("greeter", "greeter-alive"),
    ("session", "session-alive"),
    ("settings", "settings-alive"),
    ("mok", "mok-enrolled"),
    ("secure-boot", "secureboot-enabled"),
)
# And on the candidate alone, the lock stage over SSH (scripts/devvm/acceptance/run.sh), unless
# the candidate answers lock-absent; GoBack() boots the published :stable, which may predate it.
# No screendump is taken there, so the sentinel is judged in the install cases alone.
LOCK_BOOT_CHECKS = (
    ("lock", "lock-locked"),
    ("lock-wrong", "lock-wrong-ok"),
    ("lock-unlock", "lock-unlocked"),
)
BOOTS = (("upgraded-", "on the candidate"), ("rolled-back-", "after GoBack()"))


BOOTED_LAYERS = re.compile(rb"BOOTED_LAYERS (sha256:[0-9a-f]{64})")
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")


def layers_digest(diff_ids: list[str]) -> str:
    """The digest of an image's layers: its `rootfs.diff_ids` in order, one per line. The
    guest (BOOTED_PROBE) and run_iso_test.sh (jq and sha256sum on the registry config)
    compute the same. Layer digests are those of the uncompressed layers, so they survive
    what the ISO build does to the manifest and the config (issue 402)."""
    return "sha256:" + hashlib.sha256("".join(f"{d}\n" for d in diff_ids).encode()).hexdigest()


def check_booted_layers(serial: bytes, expected: str) -> tuple[bool, str, str | None]:
    """Whether the image the installed system booted has the layers of the image the ISO
    was built from. `serial` is the console log, where BOOTED_PROBE of console.py leaves
    BOOTED_LAYERS. A mismatch, no answer, and BOOTED_UNREADABLE all fail. Returns the pass,
    the report text and the booted layers digest when one was read."""
    answers = BOOTED_LAYERS.findall(serial)
    if not answers:
        unreadable = b"BOOTED_UNREADABLE" in serial
        return False, "UNREADABLE, the guest found no layers" if unreadable else "NO ANSWER", None
    booted = answers[-1].decode()
    if booted != expected:
        return False, f"MISMATCH, booted layers {booted}, expected {expected}", booted
    return True, f"layers {booted}", booted


def sentinel_pixels(pixels: bytes) -> int:
    """How many pixels of a binary PPM's RGB data are exactly the sentinel."""
    return sum(1 for i in range(0, len(pixels) - 2, 3) if pixels[i : i + 3] == SENTINEL)


def sentinel_check(out: pathlib.Path) -> tuple[bool, str]:
    """Whether the sentinel window covered at least SENTINEL_SHARE of the screen before the
    lock (screen-sentinel.ppm) and no pixel of it showed while locked (screen-lock-wrong.ppm),
    and the report text."""
    try:
        width, height, before = read_ppm(out / "screen-sentinel.ppm")
        _, _, locked = read_ppm(out / "screen-lock-wrong.ppm")
    except (OSError, ValueError) as error:
        return False, f"NO, a screendump is missing or unreadable: {error}"
    shown = sentinel_pixels(before)
    if shown < SENTINEL_SHARE * width * height:
        return False, f"NO, the window covered {shown} of {width * height} pixels before the lock"
    leaked = sentinel_pixels(locked)
    if leaked:
        return False, f"NO, {leaked} pixels of the sentinel while locked"
    return True, f"none while locked, {shown} of {width * height} pixels before the lock"


def read_phases(path: pathlib.Path) -> dict[str, int]:
    """`name epoch` lines, the first epoch of each name kept."""
    phases: dict[str, int] = {}
    if path.exists():
        for line in path.read_text().splitlines():
            name, _, epoch = line.partition(" ")
            if name and epoch.isdigit():
                phases.setdefault(name, int(epoch))
    return phases


def upgrade_stages(out: pathlib.Path) -> tuple[bool, str]:
    """Whether run.sh --ci passed, and if not, the reason in a line. A pass carries the NOTE
    lines of upgrade.log: a check the stages could not run on this :stable (#784)."""
    status_file = out / "upgrade-status"
    if not status_file.exists():
        return False, "NO, the upgrade stages never ran (no ready)"
    status = status_file.read_text().strip()
    log = out / "upgrade.log"
    lines = log.read_text(errors="replace").splitlines() if log.exists() else []
    if status == "0":
        return True, "; ".join(["passed", *(line for line in lines if line.startswith("NOTE  "))])
    if status == "124":
        return False, "NO, the upgrade stages timed out"
    first = next((line for line in lines if line.startswith("FAIL  ")), "no FAIL line in upgrade.log")
    return False, f"NO, exited {status}: {first}"


def main() -> int:
    out = pathlib.Path(sys.argv[1])
    greeter_wait = int(sys.argv[2])
    qemu_status = int(sys.argv[3])
    if sys.argv[4:] not in ([], ["secure-boot"], ["secure-boot", "upgrade"]):
        print("usage: verdict.py OUTPUT_DIR GREETER_WAIT QEMU_STATUS [secure-boot [upgrade]]", file=sys.stderr)
        return 2
    secure_boot_required = sys.argv[4:5] == ["secure-boot"]
    upgrade = sys.argv[5:] == ["upgrade"]

    phases = read_phases(out / "phases.txt")

    log = out / "serial.log"
    log_bytes = log.stat().st_size if log.exists() else 0
    shots = sorted(out.glob("screen-*.ppm"))

    installed = "installed" in phases
    kickstart_done = "kickstart-done" in phases
    profile = next((s for s in PROFILE_SIGNALS if s in phases), None)
    karg = next((s for s in KARG_SIGNALS if s in phases), None)
    origin = next((s for s in ORIGIN_SIGNALS if s in phases), None)
    greeter = next((s for s in GREETER_SIGNALS if s in phases), None)
    session = next((s for s in SESSION_SIGNALS if s in phases), None)
    settings = next((s for s in SETTINGS_SIGNALS if s in phases), None)
    lock_locked = next((s for s in LOCK_LOCKED_SIGNALS if s in phases), None)
    lock_wrong = next((s for s in LOCK_WRONG_SIGNALS if s in phases), None)
    lock_unlocked = next((s for s in LOCK_UNLOCKED_SIGNALS if s in phases), None)
    grants = next((s for s in GRANTS_SIGNALS if s in phases), None)
    locale = next((s for s in LOCALE_SIGNALS if s in phases), None)
    failures = [s for s in FAILURE_SIGNALS if s in phases]
    mok = next((s for s in MOK_SIGNALS if s in phases), None)
    secure_boot = next((s for s in SECUREBOOT_SIGNALS if s in phases), None)

    lines = ["## ISO acceptance test", ""]
    lines.append(f"- installer finished: {'yes' if installed else 'NO'}")
    lines.append(
        f"- unattended kickstart finished: {'yes' if kickstart_done else 'NO'}"
    )
    lines.append(f"- kernel profile holds: {profile if profile else 'NO'}")
    lines.append(f"- btrfs compression karg: {karg if karg else 'NO'}")
    origin_text = origin or ("unreadable (origin-unreadable)" if "origin-unreadable" in phases else "NO")
    lines.append(f"- follows :stable, signed: {origin_text}")
    # The layers of the image the ISO was built from (run_iso_test.sh resolves them from the
    # registry config of ISO_DIGEST). Both are empty in the upgrade case, whose ISO is the
    # previous :stable's and whose image the run does not know: that is said, not skipped
    # in silence.
    expected_digest = os.environ.get("ATHANOR_ISO_DIGEST", "")
    expected_layers = os.environ.get("ATHANOR_ISO_LAYERS", "")
    if bool(expected_digest) != bool(expected_layers) or not all(
        DIGEST.fullmatch(x) for x in (expected_digest, expected_layers) if x
    ):
        print("ATHANOR_ISO_DIGEST and ATHANOR_ISO_LAYERS go together, as digests", file=sys.stderr)
        return 2
    booted_ok, booted_layers = None, None
    if expected_digest:
        booted_ok, booted_text, booted_layers = check_booted_layers(
            log.read_bytes() if log.exists() else b"", expected_layers
        )
        lines.append(f"- booted the image the ISO was built from ({expected_digest}): {booted_text}")
    else:
        lines.append(
            "- booted the digest the ISO was built from: skipped (upgrade case, ISO digest not known)"
        )
    lines.append(f"- greeter reached: {greeter if greeter else 'NO'}")
    lines.append(f"- session started: {session if session else 'NO'}")
    lines.append(f"- settings opened: {settings if settings else 'NO'}")
    lock_absent = LOCK_ABSENT in phases
    sentinel_ok = False
    if not upgrade and lock_absent:
        lines.append(f"- session lock stage: not applicable, the image ships no preset of athanor-lock ({LOCK_ABSENT})")
    elif not upgrade:
        if "sentinel-up" in phases:
            sentinel_ok, sentinel = sentinel_check(out)
        else:
            sentinel = "NO (sentinel-failed)" if "sentinel-failed" in phases else "NO, the window was not opened"
        lines.append(f"- no pixel of the sentinel window on the locked screen: {sentinel}")
        lines.append(
            "- session lock (loginctl lock-session): "
            f"{lock_locked or ('NO (lock-failed)' if 'lock-failed' in phases else 'NO')}"
        )
        lines.append(
            "- wrong password rejected (PAM + LockedHint): "
            f"{lock_wrong or ('NO (lock-wrong-failed)' if 'lock-wrong-failed' in phases else 'NO')}"
        )
        lines.append(
            "- unlock with password (sendkey + LockedHint): "
            f"{lock_unlocked or ('NO (lock-unlock-failed)' if 'lock-unlock-failed' in phases else 'NO')}"
        )
    if not upgrade:
        lines.append(
            "- language and keyboard of the installer saved: "
            f"{locale or ('NO (locale-missing)' if 'locale-missing' in phases else 'NO ANSWER')}"
        )
        if grants:
            lines.append(f"- session services keep their Landlock grants: {grants}")
        elif "grants-lost" in phases:
            found = GRANTS_LOST.search(log.read_bytes() if log.exists() else b"")
            lines.append(
                "- session services keep their Landlock grants: NO, "
                f"{found.group(1).decode() if found else 'some'} journal line(s) of a service that lost a grant "
                "or could not confine itself (grants-lost; the lines follow GRANTS_LOST in serial.log)"
            )
        else:
            lines.append(
                "- session services keep their Landlock grants: NO ANSWER"
                f"{' (grants-unreadable)' if 'grants-unreadable' in phases else ''}"
            )
    if mok:
        lines.append(f"- Secure Boot certificate enrolled: {mok}")
    elif "mok-cert-absent" in phases:
        lines.append(
            "- Secure Boot certificate enrolled: NO, the image ships none (mok-cert-absent)"
        )
    else:
        lines.append("- Secure Boot certificate enrolled: NO")
    lines.append(
        f"- Secure Boot: {secure_boot if secure_boot else 'NO ANSWER'}"
        f"{' (required: secureboot-enabled)' if secure_boot_required else ''}"
    )
    if failures:
        lines.append(f"- guest failures seen: {', '.join(failures)}")
    lines.append(f"- console log: {log_bytes} bytes")
    lines.append(f"- screenshots: {len(shots)}")
    # A non-zero status from `timeout` is 124, which means the run outlived its budget
    # rather than that QEMU itself broke; both are worth naming.
    if qemu_status == 124:
        lines.append("- qemu: killed by the timeout, the run did not finish on its own")
    elif qemu_status != 0:
        lines.append(f"- qemu: exited {qemu_status}")

    if installed and phases.get("installed") and greeter:
        elapsed = phases[greeter] - phases["installed"]
        lines.append(f"- first boot to greeter: {elapsed}s (budget {greeter_wait}s)")
    if greeter and session:
        lines.append(f"- greeter to session: {phases[session] - phases[greeter]}s")
    if session and settings:
        lines.append(f"- session to settings: {phases[settings] - phases[session]}s")

    checks = {
        "installed": installed,
        "kickstart-done": kickstart_done,
        "profile": profile is not None,
        "karg": karg is not None,
        "origin": origin is not None,
        "greeter": greeter is not None,
        "session": session is not None,
        "settings": settings is not None,
        "mok": mok is not None,
        "no-guest-failure": not failures,
    }
    if not upgrade:
        checks["session-grants"] = grants is not None
        checks["locale"] = locale is not None
        if not lock_absent:
            checks["lock-locked"] = lock_locked is not None
            checks["lock-wrong-pam"] = lock_wrong is not None
            checks["lock-unlocked"] = lock_unlocked is not None
            checks["lock-sentinel"] = sentinel_ok
    if booted_ok is not None:
        checks["booted-layers"] = booted_ok
    if secure_boot_required:
        checks["mok"] = mok == "mok-enrolled"
        checks["secure-boot"] = secure_boot == "secureboot-enabled"
    if upgrade:
        checks["upgrade-stages"], stages = upgrade_stages(out)
        lines.append(f"- upgrade stages: {stages}")
        boots = read_phases(out / "upgrade-phases.txt")
        for prefix, label in BOOTS:
            judged = BOOT_CHECKS
            if prefix == "upgraded-" and prefix + LOCK_ABSENT not in boots:
                judged += LOCK_BOOT_CHECKS
            for name, signal in judged:
                checks[prefix + name] = prefix + signal in boots
            missing = [name for name, _ in judged if not checks[prefix + name]]
            lines.append(f"- {label}: {f'all {len(judged)} hold' if not missing else 'NO ' + ', '.join(missing)}")
            if prefix == "upgraded-" and prefix + LOCK_ABSENT in boots:
                lines.append(f"- {label}: the lock stage does not apply, the candidate ships no preset of athanor-lock")
    ok = all(checks.values())
    lines.insert(1, f"**{'PASS' if ok else 'FAIL'}**")
    report = "\n".join(lines) + "\n"

    (out / "verdict.md").write_text(report)
    record = {"pass": ok, "checks": checks, "image": None}
    if expected_digest:
        record["image"] = {
            "manifest_digest": expected_digest,
            "layers": {"expected": expected_layers, "booted": booted_layers},
        }
    (out / "verdict.json").write_text(json.dumps(record, indent=2) + "\n")
    print(report)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
