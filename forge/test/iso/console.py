#!/usr/bin/env python3
"""Drives the guest through GRUB, records its serial console, and notes each milestone.

Usage: console.py SOCKET LOGFILE PHASEFILE MONITOR

QEMU serves the console on SOCKET as a unix server; this connects as the client. Every
byte read is appended to LOGFILE, so the whole run can be read afterwards even for things
nobody thought to look for in advance.

PHASEFILE gets one line per milestone, as "NAME EPOCH", and it is the file the verdict
reads. The milestones are written by the kickstarts themselves rather than guessed from
installer chatter, which is why they are exact strings: the ISO's own kickstart echoes
"Install finished", ours adds "Athanor kickstart finished", and the installed system
announces itself with a login prompt or a graphical target.

This also does the one thing that makes the test unattended at all. The ISO's menu entry
boots the installer with the kickstart that ships inside it, and that one is attended by
design: it draws a summary screen and waits for a person, forever. Rather than rewriting
the ISO, which would mean testing something other than what ships, the boot commands are
typed into GRUB's own command line, with our kickstart named on the kernel line. What
runs is the ISO's kernel, initrd and stage 2; only the answers come from us.

MONITOR is QEMU's monitor socket, and it is the machine's keyboard: the greeter is drawn
on the seat, not on the serial line, so the password is typed into it through `sendkey`
once the guest has said over the serial that the greeter is up. The guest is then asked,
over the serial again, whether the desktop session came up and stayed. A screenshot is
taken through the same socket at that point, whichever way it answered. With the session
up, the settings application is started inside it through the account's own user manager,
the guest reports whether it is still running twenty seconds later, and a second
screenshot keeps what it drew.

Why the command line and not the menu editor. Editing the highlighted entry means moving
the cursor onto the `linux` line, and GRUB's editor is a full-screen editor whose line
wrapping depends on the width of the terminal it is drawing to: on a 160-column serial
console the entry's own lines wrap differently than on 80, so counting Ctrl-N presses put
the text on a blank line and GRUB then booted "a command list" instead of the entry. The
command line takes whole commands and does not care how anything is drawn. Verified by
booting it and reading what the kernel reported as its command line.
"""

import os
import pathlib
import re
import socket
import subprocess
import sys
import threading
import time

import memory_case
import pace
from memory_case import MEMORY_PROBE, MEMORY_PROBE_WAIT

# Marker -> phase name. Order matters only for reporting; each is written once. Colour
# escapes are stripped before matching: systemd wraps unit names in them on the console,
# so "[  OK  ] Started greetd.service - Greeter daemon." arrives as
# "Started \x1b[0;1;39mgreetd.service\x1b[0m - Greeter daemon.", and a needle written
# across the name never matched anything. The last two systemd lines were dead that way
# until run 34384585109 showed the unit starting with no phase recorded for it.
MARKERS = (
    (b"Install finished", "installed"),
    (b"Athanor kickstart finished", "kickstart-done"),
    (b"Kernel panic", "panic"),
    (b"Entering emergency mode", "emergency"),
    (b"login:", "login-prompt"),
    (b"Reached target graphical.target", "graphical-target"),
    (b"Started greetd.service", "greeter-unit"),
    # The guest's own answer to PROFILE_PROBE below: athanor-profile-check found the
    # installed system's kernel profile holding, reported what drifted, or could not
    # read or validate the profile at all.
    (b"PROFILE_OK", "profile-ok"),
    (b"PROFILE_DRIFT", "profile-drift"),
    (b"PROFILE_UNREADABLE", "profile-unreadable"),
    # The guest's own answer to KARG_PROBE below: whether the compression argument the
    # installer's %post puts on a btrfs root reached the command line this system booted
    # with, or whether the root is not btrfs and the question does not arise.
    (b"KARG_OK", "karg-compress-ok"),
    (b"KARG_MISSING", "karg-compress-missing"),
    (b"KARG_NOTBTRFS", "karg-compress-not-applicable"),
    (b"KARG_UNREADABLE", "karg-compress-unreadable"),
    # The guest's own answer to ORIGIN_PROBE below: whether the image the installed system
    # follows is :stable through the signature policy, or anything else.
    (b"ORIGIN_OK", "origin-stable-signed"),
    (b"ORIGIN_WRONG", "origin-wrong"),
    (b"ORIGIN_UNREADABLE", "origin-unreadable"),
    # And to LOCALE_PROBE: whether the language and the keyboard of the installer are in the
    # installed system.
    (b"LOCALE_SAVED", "locale-saved"),
    (b"LOCALE_MISSING", "locale-missing"),
    # The guest's own answer to GREETER_PROBE below: a greeter session that is still
    # there, with the shell inside it, after it has had time to die.
    (b"GREETER_ALIVE", "greeter-alive"),
    (b"GREETER_DEAD", "greeter-dead"),
    # And to SESSION_PROBE: the account's own desktop session, with the panel and the
    # wallpaper in it, still up after logging in at the greeter.
    (b"SESSION_ALIVE", "session-alive"),
    (b"SESSION_DEAD", "session-dead"),
    # And to GRANTS_PROBE: no service of the session lost a Landlock grant or refused to
    # confine itself, or one did, or the journal could not be read.
    (b"GRANTS_KEPT", "grants-kept"),
    (b"GRANTS_LOST", "grants-lost"),
    (b"GRANTS_UNREADABLE", "grants-unreadable"),
    # And to SETTINGS_PROBE: the settings application started inside that session, still
    # running after it has had time to open its window or to die trying.
    (b"SETTINGS_ALIVE", "settings-alive"),
    (b"SETTINGS_DEAD", "settings-dead"),
    # And to the lock acceptance stage (doc_lock_and_prompts.md LP18): locking with
    # loginctl, rejecting a wrong password through QEMU sendkey against real PAM with
    # LockedHint kept true, and unlocking with the guest's password after the 2 s hold.
    (b"LOCK_LOCKED", "lock-locked"),
    (b"LOCK_FAILED", "lock-failed"),
    (b"LOCK_WRONG_OK", "lock-wrong-ok"),
    (b"LOCK_WRONG_FAILED", "lock-wrong-failed"),
    (b"LOCK_UNLOCKED", "lock-unlocked"),
    (b"LOCK_UNLOCK_FAILED", "lock-unlock-failed"),
    # An image without the lock's preset, built before LP18 step 3: the lock
    # stage does not apply. And the sentinel window opened, or not, before the lock.
    (b"LOCK_ABSENT", "lock-absent"),
    (b"SENTINEL_UP", "sentinel-up"),
    (b"SENTINEL_FAILED", "sentinel-failed"),
    # And to MOK_PROBE: whether the certificate the installer asked shim to enrol is in
    # MokList, and the Secure Boot state the firmware reports. ENABLED only for the exact
    # answer: with MokSBState set, mokutil adds "SecureBoot validation is disabled in
    # shim" below "SecureBoot enabled", and shim then checks nothing it loads.
    # NOT_APPLICABLE: firmware without Secure Boot, where the installer requests nothing.
    # CERT_ABSENT: the image ships no certificate, so the installer requested nothing.
    (b"MOK_ENROLLED", "mok-enrolled"),
    (b"MOK_CERT_ABSENT", "mok-cert-absent"),
    (b"MOK_MISSING", "mok-missing"),
    (b"MOK_NOT_APPLICABLE", "mok-not-applicable"),
    (b"SECUREBOOT_ENABLED", "secureboot-enabled"),
    (b"SECUREBOOT_NOT_ENFORCED", "secureboot-not-enforced"),
    (b"SECUREBOOT_DISABLED", "secureboot-disabled"),
    # shim refusing what it is asked to load: the kernel or GRUB of an upgrade signed by a
    # key the machine does not trust (doc_update_delivery.md UD18). Seen in the upgrade
    # case, where the console holds through the reboots that SSH cannot watch.
    (b"bad shim signature", "secure-boot-refused"),
    (b"Security Violation", "secure-boot-refused"),
)
ANSI = re.compile(rb"\x1b\[[0-9;?]*[ -/]*[@-~]")

GRUB_MENU = b"GRUB version"
# What the UEFI firmware prints when it hands control to the ISO. The installed system is
# announced the same way but from a disk, as `starting Boot0004 "Athanor OS" from HD(...)`,
# which is how the two are told apart after an install.
BOOTED_FROM_CD = b'starting Boot0001 "UEFI QEMU QEMU CD-ROM'

# The boot commands, in the order GRUB wants them. They restate what the ISO's own menu
# entry does, with two additions: our kickstart, and a serial console so the installed
# system can be watched over the same line. The stage 2 label is the ISO's, set by the
# image builder; the kickstart label is the one mkfs gave the small disk the test creates.
# Both are labels and not device names because the firmware hands the disks over in
# whatever order it likes, and a test that depends on that order fails for the wrong
# reason.
BOOT_COMMANDS = (
    b"search --no-floppy --set=root -l 'Container-Installer-x86_64'",
    b"linux /images/pxeboot/vmlinuz inst.stage2=hd:LABEL=Container-Installer-x86_64"
    b" inst.ks=hd:LABEL=ATHANORKS:/collaudo.ks console=ttyS0",
    b"initrd /images/pxeboot/initrd.img",
    b"boot",
)

# Let the menu finish drawing before typing into it. It counts down from 60s, so there is
# room, and typing into a half-drawn screen is how this kind of automation goes wrong.
GRUB_SETTLE = 3.0
BETWEEN_COMMANDS = 2.0
# Milestones that settle the run: once one of these is seen there is nothing left to wait
# for, so the watcher stops and the machine is shut down. A desktop session is the answer
# the test wants; the rest are answers too, just unwelcome ones.
# A text login prompt is deliberately NOT here. The serial getty appears on the way to
# graphical.target, not instead of it, so stopping at it ends the run before the greeter
# has had a chance to start and reports a pass on a boot that never showed one. That is
# exactly what run 34259567237 did. It stays in MARKERS, because knowing the system got
# as far as a getty is useful when no greeter follows, but it no longer settles anything.
#
# Nor do the greeter unit and the graphical target. Run 34384585109 had both on the
# console while its greeter was dying: greetd started, the greeter it launched aborted
# three seconds later, three times, until the start limit. They say the system tried,
# not that it succeeded. Nor, any longer, does the greeter itself: a steady greeter is
# where the login is typed, and the run is settled by the guest's own report of a steady
# desktop session after it and, one step on, of the settings application running inside
# that session. A greeter, a session or Settings found dead is not final either: the
# diagnostics are asked for first, and the idle window then ends the run.
DECIDED = frozenset({"lock-unlocked", "lock-absent", "panic", "emergency"})

# How long the guest may say nothing before the run is called over. A first boot that has
# to relabel the filesystem is the slowest legitimate silence there is, and it does not
# take anywhere near this long; anything quieter than this has stopped for good.
IDLE_GIVE_UP = 600.0

# When the installed system offers a login and no greeter has appeared, ask it what it is
# doing rather than inferring it from what the console stopped saying. Two readings fit a
# log that ends at getty.target -- a boot stalled before graphical.target, or a boot that
# simply stopped writing to the serial once the getty owned it -- and they call for
# opposite fixes. Deduction picked wrong twice (runs 34262503262 and 34269959759); the
# machine can answer directly. The account is the one collaudo.ks creates, it exists only
# inside this VM, and the whole exchange is recorded in the console log. The same account
# is the one that logs in at the greeter.
GUEST_USER = b"collaudo"
GUEST_PASSWORD = b"collaudo"
DIAGNOSTICS = (
    b"systemctl is-system-running",
    b"systemctl get-default",
    # Remote login is off on new installs (system/disk_config/iso.toml).
    b"systemctl is-enabled sshd.service",
    b"systemctl list-jobs --no-pager",
    b"systemctl status greetd.service --no-pager -l | head -20",
    b"systemctl list-units --failed --no-pager",
    # Where the default target actually comes from. /etc wins over /usr, so if the
    # installer wrote one there it decides the boot, and the image's own
    # /usr/lib/systemd/system/default.target -> graphical.target never gets a say.
    # Fedora Silverblue ships exactly what we ship, so the difference is made at
    # install time rather than in the image.
    b"ls -l /etc/systemd/system/default.target /usr/lib/systemd/system/default.target",
    # What greetd itself said before giving up. `systemctl status` shows the unit's fate
    # but only the last few lines of its output, and in run 34288274184 it exited
    # 0/SUCCESS after 2.3s with nothing on the console: a daemon that decided there was
    # no work to do rather than one that crashed. Its own log lines say why.
    b"journalctl -u greetd.service -b --no-pager | tail -40",
    # The DRM nodes, for context: run 34293193136 showed card1 carrying a POSIX ACL, which
    # is how logind grants the active session access, so device permissions are not the
    # obstacle even though the greetd user is in no video group.
    b"ls -l /dev/dri/ 2>&1 | head",
    # Whether logind has a seat with a graphics device attached at all. wlroots asks
    # logind for the DRM node, so a session-less, seat-less system is one where a
    # compositor cannot start no matter which groups the user is in.
    b"loginctl list-seats; loginctl seat-status seat0 2>&1 | head -20",
    # Whether logind ever registered a session for greetd. cage failed with "[libseat] No
    # backend was able to open a seat", and libseat's logind backend needs a session to
    # attach to. greetd's journal shows pam_unix opening one and never pam_systemd, and
    # the console carries no "New session" line, so this is the thing to confirm.
    b"loginctl list-sessions --no-pager",
    # And whether greetd's own session ends up with a seat. The steady-state listing above
    # only ever shows collaudo's sessions: greetd's lives about two seconds, so by the time
    # anything is asked it is gone and its seat has never actually been observed. A single
    # sleep is too narrow a window to catch it -- run 34356955543 caught nothing -- so this
    # polls twenty times a second across a restart and prints whatever it finds.
    b"printf 'collaudo\\n' | sudo -S systemctl restart greetd.service;"
    b" for i in $(seq 60); do"
    b' s=$(loginctl list-sessions --no-legend 2>/dev/null | awk \'$3=="greetd" && $6=="greeter"{print $1; exit}\');'
    b' if [ -n "$s" ]; then loginctl show-session $s -p Id -p Seat -p Type -p Class -p VTNr;'
    b' break; fi; sleep 0.05; done; echo "polled: ${s:-none}"',
    # Restart greetd and watch what logind and PAM say while it tries. This is the service
    # itself rather than a hand-run copy: the manual reproduction in run 34297060397 was
    # run under sudo, which creates no logind session of its own and so could not tell a
    # broken greeter from a broken reproduction.
    b"printf 'collaudo\\n' | sudo -S systemctl reset-failed greetd.service;"
    b" printf 'collaudo\\n' | sudo -S systemctl start greetd.service; sleep 6;"
    b" journalctl -b --no-pager -u greetd -u systemd-logind --since '-20s' | tail -30",
    # The compositor's own words, and the renderer probe's before them: the session
    # script runs both under systemd-cat. greetd is started again a second after the
    # greeter fails, so any snapshot cuts one attempt in flight -- run 34365841089 ended
    # on the EGL warning of an attempt begun that same second. A tail this wide holds at
    # least one complete attempt, and xkbcomp's keysym chatter is left out so the lines
    # that matter fit in it.
    b"journalctl -b --no-pager -t athanor-greeter-probe -t athanor-greeter --since '-120s'"
    b" | grep -v 'Could not resolve keysym' | tail -50",
)
# Let each answer arrive before asking the next. Most are cheap queries on an idle guest;
# the ones that restart greetd wait inside their own command line, and the last pause
# outlasts the greeter's retry so its journal is read settled rather than mid-attempt.
DIAGNOSTIC_PAUSE = 3.0
DIAGNOSTIC_LAST_PAUSE = 14.0

# Ask the guest whether its greeter is actually up, before anything else is touched. A
# greeter that fails is started again by greetd a second later, so a greeter session
# present at one instant means little; one that is still the same session, of class
# greeter, with the shell inside it, fifteen seconds on has outlived every failure seen
# so far (the shell's own abort took three seconds). The marker is assembled by printf so
# that the console's echo of what was typed cannot pass for the answer.
#
# The session is picked by class, not by user alone: greetd's user manager holds a
# session of its own, class manager-early and listed first, and run 34398712740 answered
# GREETER_DEAD for it while the greeter session beside it was on screen. CLASS is the
# sixth column of `loginctl list-sessions`.
GREETER_PROBE = (
    b"for i in $(seq 30); do"
    b' s=$(loginctl list-sessions --no-legend 2>/dev/null | awk \'$3=="greetd" && $6=="greeter"{print $1; exit}\');'
    b' [ -n "$s" ] && break; sleep 1; done; sleep 15;'
    b' if [ -n "$s" ] && [ "$(loginctl show-session "$s" -p Class --value 2>/dev/null)" = greeter ]'
    b' && loginctl session-status "$s" 2>/dev/null | grep -q athanor-greeter-ui;'
    b" then printf 'GREETER_%s %s\\n' ALIVE \"$s\"; else printf 'GREETER_%s %s\\n' DEAD \"${s:-none}\"; fi"
)
# Thirty seconds of looking plus fifteen of watching, and a margin for the shell.
GREETER_PROBE_WAIT = 50.0

# Ask the guest whether its kernel profile holds (docs/architecture/doc_kernel_profile.md,
# section 12 item 3). athanor-profile-check's own exit status tells the three cases apart:
# 0 the profile holds, 1 drift, anything else the profile itself could not be read or
# validated. On drift or on an unreadable profile it runs a second time without --quiet,
# so its report lands in the console log next to the answer. As with the other probes,
# printf assembles the marker, so the echo of the typed line cannot pass for the answer.
PROFILE_PROBE = (
    b"athanor-profile-check --quiet; case $? in"
    b" 0) printf 'PROFILE_%s\\n' OK;;"
    b" 1) printf 'PROFILE_%s\\n' DRIFT; athanor-profile-check;;"
    b" *) printf 'PROFILE_%s\\n' UNREADABLE; athanor-profile-check;;"
    b" esac"
)
# A handful of file reads, and a margin for the report on drift or on an unreadable profile.
PROFILE_PROBE_WAIT = 10.0

# Ask the guest whether the argument the installer's %post adds on a btrfs root actually
# reached the command line it booted with. Nothing else in this test would notice its
# absence: the desktop comes up either way, and the only symptom is a root mounted
# uncompressed for the life of the machine. The %post that sets it broke once already --
# run 35280318314 aborted every install on it -- and it broke silently as far as this
# test was concerned.
#
# The filesystem is read from /sysroot rather than from /, because / on a booted ostree
# system is the composefs overlay and reports itself as one; /sysroot is the physical
# root, the same path the installer's %post stats to decide whether to set the argument
# at all. So the probe asks its question of exactly what that decision was made on.
#
# Three outcomes, and the guest decides which: OK, the root is btrfs and the argument is
# there; MISSING, the root is btrfs and it is not, which fails the run and prints the
# command line that came back instead; NOTBTRFS, the root is some other filesystem, where
# the installer sets nothing on purpose and the run may pass without it. A fourth answer
# covers a guest that cannot be asked: a /sysroot that cannot be stat'ed answers
# UNREADABLE and fails, because on this system that path is the physical root and a guest
# that cannot say what it is has not answered the question.
# The command line is compared token by token, `tr` and `grep -qxF`, so no argument that
# merely contains this one can pass for it. As with the other probes the marker is
# assembled by printf, so the console's echo of the typed line cannot pass for the answer.
KARG_COMPRESS = b"rootflags=compress=zstd:1"
KARG_PROBE = (
    b'f=$(stat -f -c %T /sysroot 2>/dev/null); case "$f" in'
    b" btrfs) if tr ' ' '\\n' < /proc/cmdline | grep -qxF '" + KARG_COMPRESS + b"';"
    b" then printf 'KARG_%s %s\\n' OK \"$f\";"
    b" else printf 'KARG_%s %s\\n' MISSING \"$f\"; cat /proc/cmdline; fi;;"
    b" \"\") printf 'KARG_%s\\n' UNREADABLE;;"
    b" *) printf 'KARG_%s %s\\n' NOTBTRFS \"$f\";;"
    b" esac"
)
# Two file reads, and a margin for the command line printed when the argument is missing.
KARG_PROBE_WAIT = 5.0

# Ask the guest which image it follows (doc_update_delivery.md UD2, ADR-0114). The
# installer's %post records <repository>:stable through the signature policy; a system
# that follows :latest, a run's own tag, or any reference not verified against
# containers-policy.json answers WRONG with the reference it found. The reference is read
# from the booted deployment's `.origin` file, not from `bootc status`: that command takes
# the sysroot lock, and while another process holds it (first boot, greenboot) it prints
# "Waiting for sysroot lock..." instead of JSON (issue 459). The `ostree=` argument of
# /proc/cmdline names the booted deployment, `<deployment>.origin` sits beside it, and
# `bootc switch --enforce-container-sigpolicy` writes `ostree-image-signed:` there
# (SignatureSource::ContainerPolicy), which is what bootc reports as `containerPolicy`.
# An origin file that cannot be read, or a command line without `ostree=`, answers
# UNREADABLE with the `ostree=` value, so the run does not call a missing file a wrong
# origin; a file read without a container reference follows no image and answers WRONG
# with `none`. As with the other probes printf assembles the marker, so the echo of the
# typed line cannot pass for the answer.
# The repository is the one the ISO was built from (ATHANOR_ISO_REPOSITORY, passed by
# run_iso_test.sh): the signed :stable of any other repository answers WRONG (issue 462).
REPOSITORY = re.compile(r"[a-z0-9][a-z0-9._-]*(:[0-9]+)?(/[a-z0-9][a-z0-9._-]*)+")


def origin_probe(repository: str) -> bytes:
    """ORIGIN_PROBE for one repository. The name goes into a shell `case` pattern, so
    only the characters of a repository name are accepted."""
    if not REPOSITORY.fullmatch(repository):
        raise ValueError(f"not a repository name: {repository!r}")
    return (
        b"p=$(tr ' ' '\\n' < /proc/cmdline | sed -n 's/^ostree=//p');"
        b" f=$(printf 'collaudo\\n' | sudo -S sh -c 'cat \"$(readlink -f /sysroot$1).origin\"' _ \"$p\");"
        b" o=$(printf '%s\\n' \"$f\" | sed -n 's/^container-image-reference=//p');"
        b' if [ -z "$f" ]; then printf \'ORIGIN_%s %s\\n\' UNREADABLE "${p:-none}"; else case "$o" in'
        b" ostree-image-signed:docker://" + repository.encode() + b":stable) printf 'ORIGIN_%s %s\\n' OK \"$o\";;"
        b" *) printf 'ORIGIN_%s %s\\n' WRONG \"${o:-none}\";;"
        b" esac; fi"
    )


# A cmdline read, a symlink and a file read under sudo.
ORIGIN_PROBE_WAIT = 10.0

# Ask the guest whether the installer saved the language and the keyboard: the values are
# the `lang` and `keyboard` of collaudo.ks. Anaconda writes the two files only with its
# Localization module on (system/disk_config/iso.toml), and without them the desktop comes
# up all the same. XKBLAYOUT, the line the login screen reads, comes from the kickstart's
# %post. After MISSING come the files found.
LOCALE_PROBE = (
    b"if grep -qxE 'LANG=\"?en_US[.]UTF-8\"?' /etc/locale.conf"
    b" && grep -qxE 'KEYMAP=\"?us\"?' /etc/vconsole.conf"
    b" && grep -qxE 'XKBLAYOUT=\"?us\"?' /etc/vconsole.conf;"
    b" then printf 'LOCALE_%s\\n' SAVED;"
    b" else printf 'LOCALE_%s\\n' MISSING; cat /etc/locale.conf /etc/vconsole.conf; fi"
)
LOCALE_PROBE_WAIT = 5.0

# Ask the guest which image it booted (issue 402). The comparison is on the layers, not on
# the manifest digest `bootc status` reports: the ISO builder re-serialises the manifest
# (the installed system's imageDigest is in no registry), and the config digest changes
# with it, while the uncompressed layer digests (`rootfs.diff_ids`) do not. ostree-ext keeps
# the image config in the booted commit's metadata, `ostree.container.image-config`; the
# guest lists its diff_ids in order and answers one short line, BOOTED_LAYERS sha256:<hex>,
# the digest of that list one id per line (the host computes the same from the registry
# config). Nothing readable answers BOOTED_UNREADABLE. The grep does not depend on how
# ostree quotes the string. As with the other probes printf assembles the marker.
BOOTED_PROBE = (
    b"p=$(tr ' ' '\\n' < /proc/cmdline | sed -n 's/^ostree=//p');"
    b' d=$(readlink -f "/sysroot$p");'
    b" c=$(printf 'collaudo\\n' | sudo -S ostree show --repo=/sysroot/ostree/repo"
    b' --print-metadata-key=ostree.container.image-config "$(basename "$d" | cut -d. -f1)");'
    b" l=$(printf '%s\\n' \"$c\" | grep -o 'diff_ids[^]]*' | grep -o 'sha256:[0-9a-f]\\{64\\}');"
    b' if [ -n "$l" ]; then printf \'BOOTED_%s sha256:%s\\n\' LAYERS'
    b' "$(printf \'%s\\n\' "$l" | sha256sum | cut -d" " -f1)";'
    b" else printf 'BOOTED_%s\\n' UNREADABLE; fi"
)
# A cmdline read, a symlink, a metadata read under sudo and one hash.
BOOTED_PROBE_WAIT = 10.0

# The password as QEMU's `sendkey` wants it, one key per command. QEMU names a letter key
# by the letter, and letters are all the password has.
GREETER_PASSWORD_KEYS = tuple(GUEST_PASSWORD.decode())

# Ask the guest whether the login at the greeter produced a desktop, the same way the
# greeter was asked about: the account's session on the seat -- the serial login is the
# same account with no seat -- of type wayland, with the session target and the units it
# gathers all still active fifteen seconds after the target came up. The units are asked
# about one by one: `systemctl is-active` given several names answers yes when any one
# of them is, and a desktop with the panel crashed out of it is exactly the failure this
# is for. The names that are down go into the answer, so a dead session says what died.
SESSION_UNITS = (
    b"athanor-session.target athanor-bar.service athanor-dock.service athanor-shelld.service"
    b" athanor-wallpaper.service"
)

def session_probe(skip_absent: bool) -> bytes:
    """The question above. With skip_absent a unit whose LoadState is not-found is not a
    dead one: it is listed after `absent:` and the session is judged without it. That is
    for the image the upgrade case starts from, which cannot ship a unit added since it
    was published; a unit that exists and is inactive or failed is down either way."""
    absent = (
        b' if [ "$u" != athanor-session.target ] && [ "$(systemctl --user show -p LoadState --value "$u")" = not-found ];'
        b' then gone="$gone $u"; else down="$down $u"; fi;'
        if skip_absent
        else b' down="$down $u";'
    )
    tail = b"${gone:+ absent:$gone}" if skip_absent else b""
    return (
        b"for i in $(seq 60); do"
        b' s=$(loginctl list-sessions --no-legend 2>/dev/null | awk \'$3=="collaudo" && $4=="seat0"{print $1; exit}\');'
        b' [ -n "$s" ] && systemctl --user -q is-active athanor-session.target && break; sleep 1; done; sleep 15;'
        b" down=;"
        + (b" gone=;" if skip_absent else b"")
        + b" for u in "
        + SESSION_UNITS
        + b"; do systemctl --user -q is-active \"$u\" ||"
        + absent
        + b" done;"
        b' if [ -n "$s" ] && [ "$(loginctl show-session "$s" -p Type --value 2>/dev/null)" = wayland ] && [ -z "$down" ];'
        b" then printf 'SESSION_%s %s%s\\n' ALIVE \"$s\" \"" + tail + b"\";"
        b" else printf 'SESSION_%s %s down:%s%s\\n' DEAD \"${s:-none}\" \"$down\" \"" + tail + b"\"; fi"
    )


SESSION_PROBE = session_probe(False)
# What the upgrade case asks wherever the guest runs the published :stable image: the
# serial console before the upgrade, and the SSH stage after GoBack() (SESSION_HELD).
# The SSH stage on the candidate asks SESSION_PROBE.
SESSION_PROBE_HELD = session_probe(True)
# Sixty seconds of looking plus fifteen of watching, and a margin.
SESSION_PROBE_WAIT = 85.0

# What to ask when the session did not come up, from the account's own serial login: its
# user manager is the one the desktop runs in, so `systemctl --user` here sees the very
# units the greeter's login started.
SESSION_DIAGNOSTICS = (
    # First, and with no line cap: the status and the whole journal of each unit the probe
    # names as down. The runs since 2026-11-22 named athanor-shelld.service in `down:` while the
    # status below, cut by `head -60`, never reached it and the journal tail was full of other
    # units. The units are asked again here rather than read back from the probe's answer,
    # which is how the probe found them; one that is active by now is not worth the lines.
    b"for u in " + SESSION_UNITS + b'; do systemctl --user -q is-active "$u" ||'
    b' { systemctl --user status "$u" --no-pager -l; journalctl --user -b --no-pager -u "$u"; }; done',
    b"loginctl list-sessions --no-pager",
    b"systemctl --user list-units --failed --no-pager",
    b"systemctl --user status athanor-session.target athanor-desktop.service"
    b" athanor-bar.service athanor-dock.service athanor-shelld.service athanor-wallpaper.service"
    b" --no-pager -l | head -60",
    # The session script's own words, and the greeter's before them, under the tags the
    # session scripts log them with.
    b"journalctl -b --no-pager -t athanor-sulphur-session -t athanor-greeter --since '-300s'"
    b" | grep -v 'Could not resolve keysym' | tail -50",
    # What the user manager did with the session: the readiness gate timing out, a unit
    # dying at start, the target never reached.
    b"journalctl --user -b --no-pager --since '-300s' | tail -60",
    # What greetd made of the login itself.
    b"printf 'collaudo\\n' | sudo -S journalctl -b --no-pager -u greetd --since '-300s' | tail -30",
    # Which system call a sandboxed unit died on. Run 34512758440 reached the session
    # target with the desktop units crash-looping on signal SYS, which is a
    # SystemCallFilter= kill, and nothing above names the call: the kernel reports it
    # only in the SECCOMP audit record, as a number. ausearch -i decodes it; the journal
    # copy is the fallback when auditd is not around to answer.
    b"printf 'collaudo\\n' | sudo -S ausearch -m SECCOMP -i --start boot 2>&1 | tail -8",
    b"printf 'collaudo\\n' | sudo -S journalctl -b --no-pager _TRANSPORT=audit"
    b" | grep -a SECCOMP | tail -4",
    # The crashing thread's stack, when systemd-coredump caught the dump.
    b"coredumpctl info --no-pager 2>&1 | grep -aE 'Signal|Command Line|#[0-9]+ ' | head -30",
)
# The session's user journal of this boot, asked once the session is up and before anything
# else is started in it: a service that loses a Landlock grant keeps running with a warning
# (`not granted: it fails the check`, system/athanor-unit/src/dirs.rs), and one that cannot
# confine itself says `cannot confine` or `refusing to run unconfined` and refuses to run.
# Neither made a run fail until #1490, where athanor-shelld died of the first and the bar,
# the dock and the launcher ran on without grants for the same reason. The answer is the marker, and after GRANTS_LOST its
# count and the lines, up to twenty, so that the log names the unit. A journal that cannot
# be read, or reads empty with the session up, is not an answer of no lines: `-q` keeps
# journalctl's notices, a permission warning among them, out of what is read.
GRANTS_PROBE = (
    b"if j=$(journalctl --user -b -q --no-pager) && [ -n \"$j\" ]; then"
    b" l=$(printf '%s\\n' \"$j\" | grep -aE 'cannot confine|refusing to run unconfined|is not granted|not granted:'); r=$?;"
    b" if [ $r -eq 0 ]; then printf 'GRANTS_%s %s\\n' LOST \"$(printf '%s\\n' \"$l\" | wc -l)\";"
    b" printf '%s\\n' \"$l\" | head -20; elif [ $r -eq 1 ]; then printf 'GRANTS_%s\\n' KEPT;"
    b" else printf 'GRANTS_%s\\n' UNREADABLE; fi;"
    b" else printf 'GRANTS_%s\\n' UNREADABLE; fi"
)
GRANTS_PROBE_WAIT = 5.0
# With the desktop up, start the settings application inside it. The serial login shares
# the account's user manager with the desktop, and that manager carries the session's
# WAYLAND_DISPLAY, so a transient unit started here opens on the seat. The application is
# COSMIC Settings: athanor-settings-rs left the image. A process that merely exists is
# not the question -- run 34581940472 answered on the process alone and its screenshot
# showed no window yet. COSMIC Settings is not a GTK application and exports no window
# object, and nothing in the image lists Wayland toplevels (wayland-info prints globals
# only), so the window itself cannot be asked for. The guest waits up to a minute for
# the application to claim its name on the session bus, which libcosmic's
# single-instance start-up does before it opens the window, then watches for twenty
# seconds -- the interval after which run 34581940472 still had no window -- and answers
# ALIVE only if the unit is still active and its journal holds no Rust panic and no
# abort or core dump. The screenshot taken on the answer is what shows the window.
# The launcher's name for an application's unit: cosmic-settings blocks on cosmic-randr, which
# athanor-sulphur serves only in the units of Settings (data/privileged-clients).
SETTINGS_UNIT = b"app-athanor-com.system76.CosmicSettings@probe"
SETTINGS_APP = b"com.system76.CosmicSettings"
SETTINGS_WATCH = b"20"
SETTINGS_CRASH = b"panicked at|code=dumped|status=6/ABRT"
SETTINGS_PROBE = (
    b"systemd-run --user --quiet --unit=" + SETTINGS_UNIT + b" cosmic-settings;"
    b" w=; for i in $(seq 60); do busctl --user status "
    + SETTINGS_APP
    + b" >/dev/null 2>&1 && { w=$i; break; }; sleep 1; done; sleep "
    + SETTINGS_WATCH
    + b"; c=$(journalctl --user -b -q --no-pager -u "
    + SETTINGS_UNIT
    + b".service | grep -acE '"
    + SETTINGS_CRASH
    + b"');"
    b' if [ -n "$w" ] && [ "$c" = 0 ] && systemctl --user -q is-active ' + SETTINGS_UNIT + b".service;"
    b" then printf 'SETTINGS_%s name-after:%ss\\n' ALIVE \"$w\";"
    b" else printf 'SETTINGS_%s name-after:%s crashes:%s %s\\n' DEAD \"${w:-never}\" \"$c\""
    b' "$(systemctl --user show '
    + SETTINGS_UNIT
    + b".service -p ActiveState -p Result -p ExecMainStatus --value | tr '\\n' ' ')\"; fi"
)
# A minute of looking for the bus name, twenty seconds of watching, and a margin.
SETTINGS_PROBE_WAIT = 90.0

# What to ask when Settings did not stay up: the unit's own account of itself, what it
# wrote before it went, and the stack if systemd-coredump caught it.
SETTINGS_DIAGNOSTICS = (
    b"systemctl --user status " + SETTINGS_UNIT + b".service --no-pager -l | head -40",
    b"journalctl --user -b --no-pager -u " + SETTINGS_UNIT + b".service | tail -40",
    b"coredumpctl info --no-pager 2>&1 | grep -aE 'Signal|Command Line|#[0-9]+ ' | head -30",
)

# Session lock acceptance (doc_lock_and_prompts.md LP18 step 3, criterion 13 of #1592). The
# stage applies to an image that ships the lock's user preset, 80-athanor-lock.preset, since
# LP18 step 3: on one without it, a candidate built before the switch, each probe answers
# LOCK_ABSENT and the stage is not run. With the preset there the lock must be enabled, which
# an installed image and an upgraded one both owe to the preset's merge into /etc (D-6 of
# #1592): any other answer, a read that fails included, is LOCK_FAILED. Nothing is started by
# hand. A full-screen window of a sentinel colour
# (sentinel_window.py) is opened before the lock and photographed; the session is locked and
# a lock is LockedHint with the lock's own `locked` line, which it logs when the compositor
# confirms the lock; a wrong password typed with QEMU sendkey fails in PAM with LockedHint
# kept, and the screen is photographed while locked: it must hold no pixel of the sentinel;
# the guest's password then unlocks after the 2 s hold. Each probe finds the session itself
# and the lock keeps its time in the runtime directory, so the probes also run one per SSH
# login (scripts/devvm/acceptance/run.sh, the upgrade case), where no screendump is taken.
WRONG_PASSWORD_KEYS = tuple("wrong")
LOCK_SESSION = (
    b'LOCK_S=$(loginctl list-sessions --no-legend | awk \'$3=="collaudo" && $4=="seat0"{print $1; exit}\');'
)
LOCK_SINCE = b'"$XDG_RUNTIME_DIR/athanor-iso-lock-since"'
SENTINEL_UNIT = b"athanor-iso-sentinel"
# Absent only when stat finds no preset file; with it, the lock enabled, or a failure.
LOCK_PRESET = b"/usr/lib/systemd/user-preset/80-athanor-lock.preset"
LOCK_GATE = (
    b" preset=$(LC_ALL=C stat -c %F " + LOCK_PRESET + b" 2>&1); found=$?;"
    b" st=$(systemctl --user is-enabled athanor-lock.service 2>&1);"
    b' if [ "$found" != 0 ] && printf %s "$preset" | grep -q "No such file or directory";'
    b" then printf 'LOCK_%s preset:none\\n' ABSENT;"
    b' elif [ "$found" != 0 ] || [ "$st" != enabled ];'
    b" then printf 'LOCK_%s stage:gate preset:%s state:%s\\n' FAILED \"$preset\" \"${st:-none}\";"
)
SENTINEL_PROBE = (
    LOCK_GATE
    + b" else systemd-run --user --quiet --collect --unit="
    + SENTINEL_UNIT
    + b" "
    + memory_case.command(pathlib.Path(__file__).with_name("sentinel_window.py").read_bytes())
    + b"; sleep 5;"
    b" if systemctl --user -q is-active " + SENTINEL_UNIT + b".service;"
    b" then printf 'SENTINEL_%s\\n' UP;"
    b" else printf 'SENTINEL_%s %s\\n' FAILED \"$(systemctl --user show -p Result --value "
    + SENTINEL_UNIT
    + b'.service)"; fi; fi'
)
SENTINEL_PROBE_WAIT = 8.0
LOCK_PROBE = (
    LOCK_SESSION
    + LOCK_GATE
    + b" else unit=$(systemctl --user is-active athanor-lock.service);"
    b' LOCK_T=$(date +%s);'
    b' hint=; locked=no;'
    b' if [ "$unit" = active ] && [ -n "$LOCK_S" ]; then'
    b' loginctl lock-session "$LOCK_S";'
    b' for i in $(seq 15); do hint=$(loginctl show-session "$LOCK_S" -p LockedHint --value);'
    b' if [ "$hint" = yes ] && journalctl --user -q -b --since "@$LOCK_T" -o cat -u athanor-lock.service'
    b" | grep -qF 'athanor-lock: locked'; then locked=yes; break; fi; sleep 1; done;"
    b' sleep 2;'
    b' fi;'
    b" date +%s > " + LOCK_SINCE + b";"
    b' if [ "$locked" = yes ];'
    b" then printf 'LOCK_%s session:%s hint:%s\\n' LOCKED \"$LOCK_S\" \"$hint\";"
    b" else printf 'LOCK_%s stage:lock unit:%s session:%s hint:%s locked-line:%s\\n' FAILED \"${unit:-none}\" \"${LOCK_S:-none}\" \"${hint:-none}\" \"$locked\"; fi; fi"
)
LOCK_PROBE_WAIT = 5.0
LOCK_WRONG_PROBE = (
    LOCK_SESSION
    + b' since=$(cat ' + LOCK_SINCE + b');'
    b' pam=no;'
    b' for i in $(seq 15); do'
    b" if printf 'collaudo\\n' | sudo -S journalctl -q -b --since \"@$since\" -o cat"
    b" | grep -qF 'pam_unix(athanor-lock:auth): authentication failure';"
    b' then pam=yes; break; fi; sleep 1; done;'
    b' hint=;'
    b' if [ -n "$LOCK_S" ]; then hint=$(loginctl show-session "$LOCK_S" -p LockedHint --value); fi;'
    b' if [ "$pam" = yes ] && [ "$hint" = yes ];'
    b" then printf 'LOCK_WRONG_%s pam:%s hint:%s\\n' OK \"$pam\" \"$hint\";"
    b" else printf 'LOCK_WRONG_%s pam:%s hint:%s\\n' FAILED \"$pam\" \"${hint:-none}\"; fi"
)
LOCK_WRONG_PROBE_WAIT = 5.0
LOCK_UNLOCK_PROBE = (
    LOCK_SESSION
    + b' hint=;'
    b' if [ -n "$LOCK_S" ]; then'
    b' for i in $(seq 15); do hint=$(loginctl show-session "$LOCK_S" -p LockedHint --value);'
    b' [ "$hint" = no ] && break; sleep 1; done;'
    b' fi;'
    b' active=$(systemctl --user is-active athanor-lock.service);'
    b' if [ "$hint" = no ] && [ "$active" = active ];'
    b" then printf 'LOCK_%s hint:%s unit:%s\\n' UNLOCKED \"$hint\" \"$active\";"
    b" else printf 'LOCK_UNLOCK_%s hint:%s unit:%s\\n' FAILED \"${hint:-none}\" \"${active:-none}\"; fi"
)
LOCK_UNLOCK_PROBE_WAIT = 5.0
LOCK_HOLD_WAIT = 2.5
LOCK_DIAGNOSTICS = (
    b"systemctl --user status athanor-lock.service --no-pager -l | head -40",
    b"journalctl --user -b --no-pager -u athanor-lock.service | tail -40",
    b"journalctl --user -b --no-pager -u " + SENTINEL_UNIT + b".service | tail -20",
    b"printf 'collaudo\\n' | sudo -S systemctl status athanor-unlockd.socket --no-pager -l | head -30",
    b"printf 'collaudo\\n' | sudo -S journalctl -b --no-pager -u 'athanor-unlockd*' -t athanor-unlockd --since '-120s' | tail -40",
    LOCK_SESSION + b' loginctl show-session "$LOCK_S" -p Id -p Active -p LockedHint -p Type -p Class 2>&1',
)
# The installer's %post requests the enrolment of the Athanor Secure Boot certificate and
# shows its one-time password, on virtual terminal 8 and on the serial console, then waits
# for Enter on that terminal (doc_kernel_profile.md section 4). The console reads the
# password from the serial line and presses Enter on the machine's keyboard, as the person
# would after writing it down.
MOK_PASSWORD = re.compile(rb"One-time password: ([a-z]{4}) ([a-z]{4}) ([a-z]{4}) ([a-z]{4})")
# At the first boot shim starts MokManager on the request, straight on its menu because the
# installer set no countdown. Each screen is recognised by its own text on the serial
# console, which OVMF's console includes, and answered on the keyboard: Enroll MOK (second
# entry), Continue (after View key 0), Yes (second), the password, then Reboot (first
# entry of the menu shown once the key is enrolled). The installer's page names some of
# these screens, so they are looked for only once the installer has finished.
MOK_MANAGER_STEPS = (
    (b"Enroll key from disk", ("down", "ret")),
    (b"View key 0", ("down", "ret")),
    (b"Enroll the key(s)?", ("down", "ret")),
    (b"Password:", ("ret",)),
    (b"Reboot", ("ret",)),
)
# MokManager draws a screen in pieces; a key pressed before it is drawn is lost.
MOK_SETTLE = 2.0
# Ask the installed system whether the certificate is enrolled and whether Secure Boot is
# on. printf assembles the markers, as in the other probes. The keys in MokList are
# exported and compared with the SHA-256 the repository pins (scripts/verify.py
# installer), so a key under the same name is not taken for Athanor's.
MOK_CERTIFICATE_SHA256 = (
    (pathlib.Path(__file__).resolve().parents[3] / "system" / "secureboot-pin.sha256")
    .read_text()
    .split()[0]
    .encode()
)
MOK_PROBE = (
    b"if [ ! -e /usr/share/athanor/secureboot/athanor-secureboot.der ];"
    b" then printf 'MOK_%s\\n' CERT_ABSENT;"
    b" elif [ ! -e /sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c ];"
    b" then printf 'MOK_%s\\n' NOT_APPLICABLE;"
    b" elif (cd \"$(mktemp -d)\" && mokutil --export && sha256sum MOK-*.der)"
    b" | grep -q '^" + MOK_CERTIFICATE_SHA256 + b" ';"
    b" then printf 'MOK_%s\\n' ENROLLED; else printf 'MOK_%s\\n' MISSING; fi;"
    b" case $(mokutil --sb-state) in"
    b" *'validation is disabled'*) printf 'SECUREBOOT_%s\\n' NOT_ENFORCED;;"
    b" 'SecureBoot enabled') printf 'SECUREBOOT_%s\\n' ENABLED;;"
    b" *) printf 'SECUREBOOT_%s\\n' DISABLED;;"
    b" esac"
)
# A few EFI variable reads.
MOK_PROBE_WAIT = 5.0
# The tests drive a fake guest that answers at once and scale every wait in the login
# path down through this; the run itself leaves it at one.
PACE = pace.from_environment()
# The upgrade case (run_iso_test.sh with UPDATE_TO): a steady Settings does not end the
# run. The serial login is ended, since a tty session makes Apply() ask for an
# administrator (UT6), `ready` is written beside the log once the getty offers its login
# again, and from then on the console types nothing and only keeps the log and the
# markers, through the reboots of the upgrade, until QEMU closes the socket.
HOLD = os.environ.get("ATHANOR_CONSOLE_HOLD") == "1"
# The probes the upgrade stages run over SSH, the same bytes as on the serial console.
PROBES = {
    "MOK": MOK_PROBE,
    "GREETER": GREETER_PROBE,
    "SESSION": SESSION_PROBE,
    "SESSION_HELD": SESSION_PROBE_HELD,
    "SETTINGS": SETTINGS_PROBE,
    "LOCK": LOCK_PROBE,
    "LOCK_WRONG": LOCK_WRONG_PROBE,
    "LOCK_UNLOCK": LOCK_UNLOCK_PROBE,
}


def phases_in(text: bytes) -> list[str]:
    """The phases whose markers appear in the text, colour escapes stripped."""
    clean = ANSI.sub(b"", text)
    return [name for needle, name in MARKERS if needle in clean]


def main() -> int:
    if sys.argv[1:2] == ["--print-probe"]:
        if len(sys.argv) != 3 or sys.argv[2] not in PROBES:
            print(f"usage: console.py --print-probe {{{','.join(PROBES)}}}", file=sys.stderr)
            return 2
        sys.stdout.buffer.write(PROBES[sys.argv[2]])
        return 0
    if sys.argv[1:2] == ["--classify"]:
        if len(sys.argv) != 3:
            print("usage: console.py --classify PREFIX < answers", file=sys.stderr)
            return 2
        for name in dict.fromkeys(phases_in(sys.stdin.buffer.read())):
            print(f"{sys.argv[2]}{name} {int(time.time())}")
        return 0
    if len(sys.argv) != 5:
        print("usage: console.py SOCKET LOG PHASES MONITOR", file=sys.stderr)
        return 2
    sock_path, log_path, phase_path, monitor_path = sys.argv[1:5]
    iso_repository = os.environ.get("ATHANOR_ISO_REPOSITORY", "")
    if not REPOSITORY.fullmatch(iso_repository):
        print(f"ATHANOR_ISO_REPOSITORY is not a repository name: {iso_repository!r}", file=sys.stderr)
        return 2
    decided = DECIDED - {"lock-unlocked", "lock-absent"} if HOLD else DECIDED

    for _ in range(180):
        if os.path.exists(sock_path):
            break
        time.sleep(1)
    else:
        print("serial socket never appeared", flush=True)
        return 1

    s = socket.socket(socket.AF_UNIX)
    s.settimeout(10)
    s.connect(sock_path)

    log = open(log_path, "wb")
    phases = open(phase_path, "a", buffering=1)
    seen: set[str] = set()
    tail = b""
    grub_done = False
    last_data = time.time()
    mok_password = b""
    mok_step = 0
    mok_armed = False

    def note(name: str) -> None:
        if name in seen:
            return
        seen.add(name)
        phases.write(f"{name} {time.time():.0f}\n")
        print(f"  console: {name} at {time.strftime('%H:%M:%S')}", flush=True)

    def boot_with_our_kickstart() -> None:
        time.sleep(GRUB_SETTLE * PACE)
        s.sendall(b"c")  # leave the menu for GRUB's command line
        time.sleep(BETWEEN_COMMANDS * PACE)
        for command in BOOT_COMMANDS:
            s.sendall(command + b"\n")
            time.sleep(BETWEEN_COMMANDS * PACE)
        note("grub-booted")

    def ask(command: bytes, wait: float) -> None:
        """Type a command at the guest's serial shell and let its answer arrive."""
        # A leading space absorbs the first characters, which the serial line drops
        # after heavy output: run 34295559310 received `echo collaudo | sudo ...` as
        # `ho collaudo | sudo ...` and the diagnostic was lost to "command not found".
        # A space is also what keeps the line out of bash history, which is fitting
        # for one that carries a password.
        s.sendall(b"   " + command + b"\n")
        time.sleep(wait * PACE)

    def monitor(*commands: str) -> None:
        """Send commands to QEMU's monitor: the keyboard and the screen are there."""
        script = str(pathlib.Path(__file__).with_name("monitor.py"))
        subprocess.run([sys.executable, script, monitor_path, *commands], check=True)

    def press_soon(*keys: str) -> None:
        """Press keys after MOK_SETTLE, while this loop goes on reading the serial line:
        QEMU drops what the guest writes once the socket stops taking it, and MokManager
        redraws whole screens. Run 2026-10-14 lost "View key 0" to a blocking wait."""
        commands = [f"sendkey {key}" for key in keys]
        threading.Timer(MOK_SETTLE * PACE, monitor, args=commands).start()

    def ask_about_the_greeter() -> None:
        """Log in over the serial and ask whether the greeter is up."""
        s.sendall(GUEST_USER + b"\n")
        time.sleep(DIAGNOSTIC_PAUSE * PACE)
        s.sendall(GUEST_PASSWORD + b"\n")
        time.sleep(DIAGNOSTIC_PAUSE * PACE)
        ask(MOK_PROBE, MOK_PROBE_WAIT)
        note("mok-asked")
        ask(PROFILE_PROBE, PROFILE_PROBE_WAIT)
        note("profile-asked")
        ask(KARG_PROBE, KARG_PROBE_WAIT)
        note("karg-asked")
        ask(origin_probe(iso_repository), ORIGIN_PROBE_WAIT)
        note("origin-asked")
        # The upgrade case boots an ISO whose layers the run does not know (HOLD).
        if not HOLD:
            ask(BOOTED_PROBE, BOOTED_PROBE_WAIT)
            note("booted-asked")
            # Nor does it ask the published :stable, whose installer saved neither file.
            ask(LOCALE_PROBE, LOCALE_PROBE_WAIT)
            note("locale-asked")
        ask(GREETER_PROBE, GREETER_PROBE_WAIT)
        note("greeter-asked")

    def log_in_at_the_greeter() -> None:
        """Type the password at the greeter, on the machine's keyboard, then ask the
        guest whether the desktop came up, and keep a picture of the screen as it is
        when it answers."""
        monitor(*(f"sendkey {key}" for key in GREETER_PASSWORD_KEYS), "sendkey ret")
        ask(SESSION_PROBE_HELD if HOLD else SESSION_PROBE, SESSION_PROBE_WAIT)
        monitor(f"screendump {pathlib.Path(log_path).with_name('screen-session.ppm')}")
        note("login-sent")

    def open_settings() -> None:
        """Start Settings inside the desktop session and ask the guest whether its
        window came up and stayed. The picture is taken when the answer arrives."""
        # The upgrade case starts from the published :stable, whose services may still
        # lose grants that the candidate no longer does; only the candidate is asked.
        if not HOLD:
            ask(GRANTS_PROBE, GRANTS_PROBE_WAIT)
            note("grants-asked")
        # The session's memory is read first, so that Settings is not part of it.
        ask(MEMORY_PROBE, MEMORY_PROBE_WAIT)
        ask(SETTINGS_PROBE, SETTINGS_PROBE_WAIT)
        note("settings-asked")

    def open_sentinel() -> None:
        """On an image that enables the lock, open the sentinel window in the session."""
        ask(SENTINEL_PROBE, SENTINEL_PROBE_WAIT)
        note("sentinel-asked")

    def lock_session() -> None:
        """Photograph the sentinel window, then lock the session over the serial console with
        the lock the session started; the probe records the time before the wrong password."""
        monitor(f"screendump {pathlib.Path(log_path).with_name('screen-sentinel.ppm')}")
        note("sentinel-shot")
        ask(LOCK_PROBE, LOCK_PROBE_WAIT)
        note("lock-asked")

    def try_wrong_password() -> None:
        """Type a wrong password one key at a time via QEMU sendkey, then ret, and ask
        for PAM's failure in the journal and LockedHint."""
        monitor(*(f"sendkey {key}" for key in WRONG_PASSWORD_KEYS), "sendkey ret")
        note("lock-wrong-sent")
        ask(LOCK_WRONG_PROBE, LOCK_WRONG_PROBE_WAIT)

    def unlock_session() -> None:
        """Keep a screendump of the locked screen after the wrong password, wait out the
        2 s hold, then type the guest's password via QEMU sendkey and check unlock."""
        monitor(f"screendump {pathlib.Path(log_path).with_name('screen-lock-wrong.ppm')}")
        note("lock-wrong-shot")
        time.sleep(LOCK_HOLD_WAIT * PACE)
        monitor(*(f"sendkey {key}" for key in GREETER_PASSWORD_KEYS), "sendkey ret")
        note("lock-unlock-sent")
        ask(LOCK_UNLOCK_PROBE, LOCK_UNLOCK_PROBE_WAIT)

    def collect(diagnostics: tuple[bytes, ...]) -> None:
        """Record what systemd says about itself."""
        for index, command in enumerate(diagnostics):
            last = index == len(diagnostics) - 1
            ask(command, DIAGNOSTIC_LAST_PAUSE if last else DIAGNOSTIC_PAUSE)
        note("diagnostics-sent")

    while True:
        try:
            chunk = s.recv(65536)
            if not chunk:
                note("console-closed")
                break
        except socket.timeout:
            chunk = b""
        except OSError as exc:
            print(f"  console: {exc}", flush=True)
            break

        if chunk:
            log.write(chunk)
            log.flush()
            # Markers are read over the whole chunk before the tail is cut: the answers to
            # questions asked back to back arrive in one chunk, and a long memory answer
            # pushed the grants answer before it out of the tail. A bounded tail still
            # keeps a marker split across two chunks and memory flat over megabytes.
            window = tail + chunk
            tail = window[-8000:]
            last_data = time.time()
            for name in phases_in(window):
                note(name)

        # The menu is answered once, on the way in. After the install the machine restarts
        # into GRUB again, and that second menu must be left alone: the entry it offers is
        # the installed system, which is exactly what the test wants booted, and it times
        # out on its own.
        if GRUB_MENU in tail and not grub_done:
            grub_done = True
            boot_with_our_kickstart()
            tail = b""

        # Booting the CD again after an install means the machine ignored the disk it just
        # wrote and will keep reinstalling until the run is killed. Say so and stop rather
        # than spending the rest of the budget on it.
        #
        # The test is what the firmware announces it is starting, not the presence of a
        # GRUB menu: the installed system has a GRUB of its own and shows it on the way
        # up, so treating any second menu as a loop ends the run at the exact moment it
        # was about to succeed. That is what an earlier version of this check did.
        if "installed" in seen and BOOTED_FROM_CD in tail:
            note("reinstall-loop")
            break

        # The installer shows the one-time password of the MOK request and waits for
        # Enter. Once.
        if not mok_password and (found := MOK_PASSWORD.search(ANSI.sub(b"", tail))):
            mok_password = b"".join(found.groups())
            note("mok-password-shown")
            press_soon("ret")
            tail = b""

        # At the first boot MokManager asks for it: one screen at a time, in order.
        if "kickstart-done" in seen and not mok_armed:
            mok_armed = True
            tail = ANSI.sub(b"", tail).rpartition(b"Athanor kickstart finished")[2]
        if mok_armed and mok_password and mok_step < len(MOK_MANAGER_STEPS):
            needle, keys = MOK_MANAGER_STEPS[mok_step]
            if needle in ANSI.sub(b"", tail):
                if needle == b"Password:":
                    keys = (*mok_password.decode(), *keys)
                press_soon(*keys)
                mok_step += 1
                note("mokmanager-shown" if mok_step == 1 else f"mokmanager-step-{mok_step}")
                if mok_step == len(MOK_MANAGER_STEPS):
                    note("mok-confirmed")
                tail = b""

        # A login prompt on the installed system is where the questions start. Ask once,
        # then keep reading: the answers arrive as ordinary console output and land in
        # the log like everything else.
        if (
            "installed" in seen
            and "login-prompt" in seen
            and "greeter-asked" not in seen
            and not (seen & decided)
        ):
            ask_about_the_greeter()
            tail = b""

        # A steady greeter is where the login happens. Once.
        if "greeter-alive" in seen and "login-sent" not in seen:
            log_in_at_the_greeter()
            tail = b""

        # A steady session is where Settings is opened. Once.
        if "session-alive" in seen and "settings-asked" not in seen:
            open_settings()
            tail = b""

        # The guest has said whether Settings came up: keep the screen as it is now, with
        # the window on it or with whatever is there instead.
        if (seen & {"settings-alive", "settings-dead"}) and "settings-shot" not in seen:
            monitor(
                f"screendump {pathlib.Path(log_path).with_name('screen-settings.ppm')}"
            )
            note("settings-shot")

        # After Settings is up and photographed (when not holding for an upgrade), run
        # the lock acceptance stage: the sentinel window, its picture and the lock via
        # loginctl, a wrong password via sendkey against real PAM with a picture while
        # locked, then the unlock via sendkey after the 2 s hold. An image without the
        # lock's preset answers LOCK_ABSENT, which ends the run.
        if (
            not HOLD
            and "settings-alive" in seen
            and "settings-shot" in seen
            and "sentinel-asked" not in seen
        ):
            open_sentinel()
            tail = b""
        if not HOLD and "sentinel-up" in seen and "lock-asked" not in seen:
            lock_session()
            tail = b""
        if not HOLD and "lock-locked" in seen and "lock-wrong-sent" not in seen:
            try_wrong_password()
            tail = b""
        if not HOLD and "lock-wrong-ok" in seen and "lock-unlock-sent" not in seen:
            unlock_session()
            tail = b""

        # The upgrade case: end the serial login once Settings is steady, then wait for
        # the getty to offer its login again before saying the guest is ready.
        if HOLD and "settings-alive" in seen and "logged-out" not in seen:
            s.sendall(b"   exit\n")
            note("logged-out")
            tail = b""
        if "logged-out" in seen and "ready" not in seen and b"login:" in ANSI.sub(b"", tail):
            pathlib.Path(log_path).with_name("ready").write_text(f"{time.time():.0f}\n")
            note("ready")

        # Whichever of the three died is the one worth interrogating.
        if "diagnostics-sent" not in seen:
            if "greeter-dead" in seen:
                collect(DIAGNOSTICS)
                tail = b""
            elif "session-dead" in seen:
                collect(SESSION_DIAGNOSTICS)
                tail = b""
            elif "settings-dead" in seen:
                collect(SETTINGS_DIAGNOSTICS)
                tail = b""
            elif seen & {"sentinel-failed", "lock-failed", "lock-wrong-failed", "lock-unlock-failed"}:
                collect(LOCK_DIAGNOSTICS)
                tail = b""

        # The run is over the moment there is an answer. Waiting past a session, a panic
        # or an emergency shell only spends the budget on a question already settled, and
        # this watcher ending is what shuts the machine down.
        if seen & decided:
            # The rest of the answer's line may still be on its way -- run 34588077759 kept
            # "SETTINGS_ALIVE " and lost the timing after it -- so give it a moment to land
            # in the log before the machine is shut down.
            s.settimeout(2 * PACE)
            try:
                log.write(s.recv(65536))
            except (socket.timeout, OSError):
                pass
            break

        # Nothing has been said for a long time and nothing is expected: a guest that
        # stopped talking before reaching a session is not going to start again. The
        # window is generous enough to cover a first boot that relabels the filesystem.
        # Once the guest has answered the diagnostics there is nothing further to wait
        # for, so the generous window that covers a slow first boot no longer applies.
        # Once ready, the upgrade stages drive the guest over SSH and the serial line can
        # stay silent for as long as they take: the socket closing ends the hold.
        window = 120.0 if "diagnostics-sent" in seen else IDLE_GIVE_UP
        if "ready" not in seen and time.time() - last_data > window:
            note("idle-timeout")
            break

    log.close()
    phases.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
