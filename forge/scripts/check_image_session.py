#!/usr/bin/python3
"""Fail when a system image lacks the session lock, the polkit agent, the volume keys or the file
chooser that release 0.9 ships.

Usage: check_image_session.py [IMAGE_ROOT]
system/check-image-session.sh runs it inside a built image (IMAGE_ROOT defaults to /).

The locker is athanor-lock since LP18 step 3 (doc_lock_and_prompts.md): a guard user unit the
session target wants, enabled by its user preset, which unlocks through athanor-unlockd's socket,
enabled by a system preset, and its PAM stacks; the compositor grants the session lock to its
unit alone, and nothing supervises a locker any more (doc_session.md, SN9). Since LP18 step 5 the
polkit agent is athanor-polkit-agent on polkit's socket-activated helper, a guard user unit the
session target wants, and athanor-osd, which holds the power key and draws the end-of-session
dialogs, is another (doc_osd.md OD17 step 5); athanor-idle,
the idle trigger since SD22's I4, is a user unit the session target wants, and the only activation
of org.freedesktop.ScreenSaver; athanor-a11y, which starts Orca from its key, is another, and
Orca's unit carries Athanor's drop-in (doc_accessibility.md AX3, AX4). Each line below is a way the image has lost one of them without a
build failure: a package dropped from packages.json, the lock's unit or the helper's socket not
enabled, or one without the other, a PAM stack of the lock missing, a drop-in that sets the lock's
environment (#1845), a second grant of the session lock, the old supervisor back, the lock's, the agent's or the
idle daemon's unit no longer wanted by the session, masked, taken out of NoNewPrivileges or given
another ExecStart by a drop-in, a second ScreenSaver activation file, the helper socket not enabled or enabled without its unit file, the helper setuid
again (polkit 126), the helper's sandbox read-only over pam_faillock's tally directory (#144,
#445), anything that would start the retired cosmic-settings-daemon again (SD22 step 8), mono
audio's schema org.athanor.desktop.audio missing, a portal interface
routed by athanor-portals.conf to a backend that is not installed, does not implement it or
cannot be activated, FileChooser routed to none, which fails every Open and Save of a Flatpak
application (#144), cosmic-comp's session back (#1602), the root greeter daemon of CVE-2026-25704 enabled, and the GSettings
schema directory that does not compile or no longer yields the vendor defaults of the appearance
store (#472): glib2's transfiletriggerin hides a failed glib-compile-schemas, which leaves every
key of every schema invisible, and a font directory without a valid system cache, which
fontconfig's scriptlets delete when SOURCE_DATE_EPOCH is set (system/Containerfile), so a program
with no writable cache, such as the greeter, rescans every font at each start. The last two checks
run the image's own tools, so only on the running image's /. Last, the image's
/etc/usbguard/usbguard-daemon.conf and rules.conf must be athanor-system-config's, 0600 root root:
the usbguard RPM ships both in /etc, and tmpfiles never replaces a file that exists, so the daemon
ran on the package's default configuration (#1948). And athanor-system-config's drop-in of
usbguard.service must start the daemon as the package's unit does, but for its configuration.
"""

import configparser
import os
import pathlib
import shlex
import stat
import subprocess
import sys

from check_image_contacts import enabled_units, is_masked

BINARIES = (
    "usr/bin/athanor-lock",
    "usr/libexec/athanor-unlockd",
    "usr/bin/athanor-idle",
    "usr/bin/athanor-polkit-agent",
    "usr/bin/athanor-osd",
    "usr/bin/athanor-a11y",
    # The one session the greeter starts (doc_session.md, SN14): without it nobody signs in.
    "usr/bin/athanor-sulphur-session",
    # What that script execs when the session cannot start (SN17), its only fallback.
    "usr/libexec/athanor-recovery/session-console",
)
COMPOSITOR = "usr/bin/athanor-sulphur"
# The supervisor of the old locker, which left at LP18 step 3 (doc_session.md, SN9), and the
# session script that sourced it.
SUPERVISOR = "usr/libexec/athanor/session-components"
SESSION_SCRIPT = "usr/bin/athanor-sulphur-session"
# cosmic-comp's session, retired by #1602 (doc_session.md, SN14).
RETIRED_SESSION = ("usr/bin/athanor-session", "usr/bin/athanor-desktop")
# The lock, its helper's socket and template, and the PAM stacks the helper runs (LP8, D30).
LOCK = "athanor-lock.service"
UNLOCKD_SOCKET = "athanor-unlockd.socket"
UNLOCKD_SERVICE = "athanor-unlockd@.service"
LOCK_PAM = ("usr/lib/pam.d/athanor-lock", "usr/lib/pam.d/athanor-lock-fingerprint")
# athanor-i18n's catalog override, which a drop-in could set for the lock (#1845).
LOCK_CATALOG = "ATHANOR_I18N_CATALOG"
# The compositor's allow-list (doc_own_stack.md OS4) and the one grant of the session lock (LP3).
ALLOW_LIST = "usr/share/athanor/sulphur/privileged-clients"
SESSION_LOCK = "ext_session_lock_manager_v1"
LOCK_GRANT = ("/usr/bin/athanor-lock", LOCK)
# Unit directories as an image has them, the lowest priority first (systemd.unit(5), "User Unit
# Search Path": /etc/xdg/systemd/user comes from XDG_CONFIG_DIRS and beats /etc/systemd/user).
USER_UNITS = (
    "usr/lib/systemd/user",
    "usr/local/lib/systemd/user",
    "usr/share/systemd/user",
    "usr/local/share/systemd/user",
    "run/systemd/user",
    "etc/systemd/user",
    "etc/xdg/systemd/user",
)
SYSTEM_UNITS = (
    "usr/lib/systemd/system",
    "usr/local/lib/systemd/system",
    "run/systemd/system",
    "etc/systemd/system",
)
AGENT = "athanor-polkit-agent.service"
AGENT_UNIT = f"{USER_UNITS[0]}/{AGENT}"
OSD = "athanor-osd.service"
IDLE = "athanor-idle.service"
IDLE_BUS_NAME = "org.freedesktop.ScreenSaver"
# doc_accessibility.md AX3 and AX4: the watcher that starts Orca from its key, and Orca's drop-in.
A11Y = "athanor-a11y.service"
ORCA = "orca.service"
ORCA_DROPIN = "usr/lib/systemd/user/orca.service.d/athanor.conf"
SESSION_TARGET = "usr/lib/systemd/user/athanor-session.target"
HELPER = "usr/lib/polkit-1/polkit-agent-helper-1"
HELPER_SOCKET = "polkit-agent-helper.socket"
HELPER_SERVICE = "polkit-agent-helper@.service"
TALLY_DIR = "/run/faillock"
# Retired at SD22 step 8 (doc_session_daemons.md): its roles are athanor-sessiond's and
# athanor-osd's. Its RPM stays while cosmic-settings requires it, but nothing starts it: no
# unit, no want or requirement of one, no D-Bus activation and no autostart entry.
RETIRED = "cosmic-settings-daemon"
RETIRED_UNIT = f"{RETIRED}.service"
# The dependencies that start a unit with the one naming it.
STARTING = {"Wants", "Requires", "Requisite", "BindsTo", "Upholds"}
# The directories of links that do the same, and the lines of a unit that run a program.
STARTING_DIRS = (".wants", ".requires", ".upholds")
RUNNING = {"ExecStartPre", "ExecStart", "ExecStartPost"}
# Where XDG autostart entries are.
AUTOSTART = "etc/xdg/autostart"
# The mono-audio key athanor-sessiond reads and applies (doc_accessibility.md AX19).
AUDIO_SCHEMA = "usr/share/glib-2.0/schemas/org.athanor.desktop.audio.gschema.xml"
# What %t expands to in a user unit: the user's runtime directory, any user's.
USER_RUNTIME_DIR = "/run/user/UID"
# xdg-desktop-portal reads athanor-portals.conf for XDG_CURRENT_DESKTOP=Athanor:COSMIC
# (doc_portal.md PT1); each backend it names is a portal file whose DBusName the bus activates.
PORTALS_CONF = "usr/share/xdg-desktop-portal/athanor-portals.conf"
# Where xdg-desktop-portal 1.20 looks for the configuration in an image, the highest precedence
# first (portals.conf(5)); in each directory the files of XDG_CURRENT_DESKTOP=Athanor:COSMIC
# come in that order, then portals.conf. Only the first file found is read.
PORTALS_CONF_DIRS = (
    "etc/xdg/xdg-desktop-portal",
    "etc/xdg-desktop-portal",
    # 60-athanor-cosmic-defaults.conf prepends this directory to XDG_DATA_DIRS.
    "usr/share/athanor/cosmic-defaults/xdg-desktop-portal",
    "usr/local/share/xdg-desktop-portal",
    "usr/share/xdg-desktop-portal",
)
PORTALS_CONF_NAMES = ("athanor-portals.conf", "cosmic-portals.conf", "portals.conf")
# ProtectHome= values that make /run/user inaccessible or empty (systemd.exec(5)).
HOME_HIDING = ("1", "y", "yes", "t", "true", "on", "tmpfs")
DESKTOPS = ("athanor", "cosmic")  # XDG_CURRENT_DESKTOP=Athanor:COSMIC, lowercased
HOME_DIRS = ("/home", "/root", "/run/user")
PORTALS_DIR = "usr/share/xdg-desktop-portal/portals"
DBUS_SERVICES = "usr/share/dbus-1/services"
# The session bus's activation directories an image can fill: XDG_DATA_DIRS, with the directory
# 60-athanor-cosmic-defaults.conf prepends, then the standard one (dbus-daemon(1)). The user's
# XDG_DATA_HOME is not in the image.
SESSION_SERVICE_DIRS = (
    "usr/share/athanor/cosmic-defaults/dbus-1/services",
    "usr/local/share/dbus-1/services",
    DBUS_SERVICES,
)
FILE_CHOOSER = "org.freedesktop.impl.portal.FileChooser"
GREETER_DAEMON = "cosmic-greeter-daemon.service"
SCHEMA_DIR = "/usr/share/glib-2.0/schemas"
# The sources system/Containerfile installs into the image's /etc/usbguard; check-image-session.sh
# mounts the checkout's forge/ at /forge, beside this script.
USBGUARD_SOURCES = (
    pathlib.Path(__file__).resolve().parents[1] / "specs/athanor-system-config/SOURCES/etc/usbguard"
)
USBGUARD_FILES = ("usbguard-daemon.conf", "rules.conf")
USBGUARD_UNIT = "usr/lib/systemd/system/usbguard.service"
USBGUARD_DROP_IN = f"{USBGUARD_UNIT}.d/50-athanor-start.conf"
FONT_DIR = "/usr/share/fonts"
FONT_CACHE_VALID = ": skipping, existing cache is valid: "
# What 90_athanor-appearance.gschema.override, 90_athanor-network.gschema.override and
# org.athanor.desktop.appearance.gschema.xml ship: (schema, key, the value gsettings prints).
SCHEMA_DEFAULTS = (
    ("org.gnome.desktop.interface", "accent-color", "'purple'"),
    ("org.gnome.desktop.interface", "icon-theme", "'Adwaita'"),
    ("org.athanor.desktop.appearance", "accent-mode", "'fixed'"),
    ("org.gnome.system.wsdd", "display-mode", "'disabled'"),
)


def assignments(path, key, section="Service"):
    """The values of the active `key=` lines of one section of a unit file, in order; an empty
    value is kept, since it resets a list."""
    values = []
    current = None
    for line in path.read_text().splitlines():
        line = line.strip()
        if line.startswith("[") and line.endswith("]"):
            current = line[1:-1]
            continue
        name, eq, value = line.partition("=")
        if eq and current == section and name.strip() == key:
            values.append(value.strip())
    return values


def settings(path, key, section="Service"):
    """Every value of the active `key=` lines of one section, split on whitespace."""
    return [w for v in assignments(path, key, section) for w in v.split()]


def dropins(root, dirs, unit):
    """The unit's *.conf drop-ins in the order systemd applies them: by file name, one in a
    later directory of `dirs` replacing the same name in an earlier one."""
    found = {}
    for d in dirs:
        if (root / d / f"{unit}.d").is_dir():
            found.update({p.name: p for p in (root / d / f"{unit}.d").glob("*.conf")})
    return [found[n] for n in sorted(found)]


def path_list(files, key):
    """The effective value of a path-list setting such as ReadWritePaths= across files: each
    assignment adds to the list and an empty one empties it."""
    paths = []
    for f in files:
        for v in assignments(f, key):
            paths = paths + v.split() if v else []
    return paths


def normalised(entry, runtime):
    """A path entry without its - and + prefixes, with %t expanded to runtime (/run for a
    system unit, USER_RUNTIME_DIR for a user unit) and with repeated and trailing slashes
    removed; None for a relative path, which systemd rejects and drops. Any other specifier
    raises ValueError: this check does not expand it."""
    path = entry.lstrip("-+").replace("%t", runtime)
    if "%" in path:
        raise ValueError(entry)
    if not path.startswith("/"):
        return None
    return "/" + "/".join(part for part in path.split("/") if part)


def depth_covering(entries, path, runtime):
    """The depth of the deepest entry that is path or one of its parents, / being 0; -1 when
    none is."""
    depths = [-1]
    for entry in entries:
        e = normalised(entry, runtime)
        if e is None:
            continue
        if e == "/" or path == e or path.startswith(e + "/"):
            depths.append(0 if e == "/" else e.count("/"))
    return max(depths)


def locate(root, dirs, unit):
    """(file, None) for the unit file systemd loads from dirs, the lowest priority first; (None,
    directory) when a mask in that directory wins; (None, None) when there is none."""
    for d in reversed(dirs):
        if d != dirs[0] and is_masked(root / d, unit):
            return None, d
        if (root / d / unit).is_file():
            return root / d / unit, None
    return None, None


def writable_problems(root, dirs, unit, path, runtime, if_masked, if_read_only):
    """The unit as systemd loads it from dirs (a later directory over an earlier one, then the
    drop-ins) must leave path writable when it sets ProtectSystem=strict; %t expands to
    runtime. Any InaccessiblePaths= entry covering path fails, whatever its depth: systemd
    drops every mount below an inaccessible one (namespace.c drop_inaccessible). Of the
    ReadWritePaths= and ReadOnlyPaths= entries covering it, the deepest decides, and read-only
    wins a tie; ProtectHome=read-only counts as ReadOnlyPaths=/home /root /run/user, and
    ProtectSystem=strict leaves read-only what no ReadWritePaths= covers. A ProtectHome= that hides those three, a TemporaryFileSystem= or an
    InaccessiblePaths= over path fails with or without ProtectSystem=strict. A bind mount that
    re-exposes a hidden path is not modelled and is reported as hidden: a false failure, which
    is fail-closed and acceptable because no shipped unit does it. if_masked and if_read_only
    say what breaks."""
    unit_file, masked_in = locate(root, dirs, unit)
    if masked_in:
        return [f"{unit} is masked in /{masked_in}: {if_masked}"]
    if not unit_file:
        return [f"/{dirs[0]}/{unit} is missing"]
    files = [unit_file] + dropins(root, dirs, unit)
    strict = [v for f in files for v in assignments(f, "ProtectSystem")][-1:] == [
        "strict"
    ]
    try:
        writable = depth_covering(path_list(files, "ReadWritePaths"), path, runtime)
        read_only = depth_covering(path_list(files, "ReadOnlyPaths"), path, runtime)
        hidden = depth_covering(path_list(files, "InaccessiblePaths"), path, runtime)
        tmpfs = [e.split(":")[0] for e in path_list(files, "TemporaryFileSystem")]
        emptied = depth_covering(tmpfs, path, runtime)
    except ValueError as e:
        message = (
            f"{unit} names the path {e} with a specifier other than %t, "
            "which this check does not expand"
        )
        return [message]
    protect_home = [v for f in files for v in assignments(f, "ProtectHome")][-1:]
    home = protect_home[0].lower() if protect_home else ""
    for h in HOME_DIRS:
        if path == h or path.startswith(h + "/"):
            if home in HOME_HIDING:
                hidden = max(hidden, 0)
            elif home == "read-only":
                read_only = max(read_only, h.count("/"))
    unwritable = (strict and writable < 0) or (read_only >= 0 and read_only >= writable)
    if unwritable or hidden >= 0 or emptied >= 0:
        return [f"{unit} leaves {path} read-only or hidden: {if_read_only}"]
    return []


def ini(path):
    """A key file as {section: {key: value}}, keys kept as written."""
    parser = configparser.ConfigParser(interpolation=None)
    parser.optionxform = str
    parser.read_string(path.read_text(), str(path))
    return {s: dict(parser[s]) for s in parser.sections()}


def wildcard_backend(root, interface):
    """The portal file a `*` route picks for interface, as xdg-desktop-portal 1.20 sorts them
    (sort_impl_by_use_in_and_name): the first of the session's desktops a file's UseIn= names
    goes first, then the file name; None when no file lists the interface."""

    def rank(q):
        use_in = ini(q).get("portal", {}).get("UseIn", "").lower().split(";")
        return next(
            (i for i, d in enumerate(DESKTOPS) if d in use_in), len(DESKTOPS)
        ), q.name

    listing = [
        q
        for q in (root / PORTALS_DIR).glob("*.portal")
        if interface in ini(q).get("portal", {}).get("Interfaces", "").split(";")
    ]
    return min(listing, key=rank).stem if listing else None


def activation_problem(root, bus_name):
    """Why the bus cannot start bus_name from /usr/share/dbus-1/services, or None: the file
    must exist, name the bus name, and have an Exec= binary in the image or a SystemdService=
    unit among the user units; SystemdService=, when set, is the one that counts."""
    if not bus_name:
        return "the portal file has no DBusName"
    service = root / DBUS_SERVICES / f"{bus_name}.service"
    if not service.is_file():
        return "no activation file"
    try:
        entry = ini(service).get("D-BUS Service", {})
    except configparser.Error as e:
        return f"unreadable activation file ({e.__class__.__name__})"
    if entry.get("Name") != bus_name:
        return f"the activation file names '{entry.get('Name', '')}'"
    unit = entry.get("SystemdService")
    if unit:  # the bus starts the unit; Exec= is only a fallback
        if locate(root, USER_UNITS, unit)[0]:
            return None
        return f"its SystemdService= unit {unit} is absent or masked"
    exec_line = entry.get("Exec", "").split()
    if exec_line and os.path.lexists(root / exec_line[0].lstrip("/")):
        return None
    return "its Exec= binary is absent from the image"


def portal_problems(root):
    """Every backend athanor-portals.conf names, other than none, must be an installed portal
    file that lists the interface, with a D-Bus activation file for its DBusName; FileChooser
    must name one. The default= line is not followed: PT1 names every interface."""
    conf = next(
        (
            root / d / n
            for d in PORTALS_CONF_DIRS
            for n in PORTALS_CONF_NAMES
            if (root / d / n).is_file()
        ),
        None,
    )
    if conf is None:
        return [f"/{PORTALS_CONF} is missing"]
    routes = ini(conf).get("preferred", {})
    found = []
    for interface, value in routes.items():
        if interface == "default":
            continue
        names = []
        for n in value.split(";"):
            if n == "*":
                first = wildcard_backend(root, interface)
                if first is None:
                    found.append(f"{interface} goes to *, and no portal file lists it")
                names.append(first)
            elif n not in ("", "none"):
                names.append(n)
        for name in [n for n in names if n]:
            portal = root / PORTALS_DIR / f"{name}.portal"
            if not portal.is_file():
                found.append(
                    f"{interface} goes to {name}, and /{portal.relative_to(root)} is missing"
                )
                continue
            entry = ini(portal).get("portal", {})
            if interface not in entry.get("Interfaces", "").split(";"):
                found.append(
                    f"{interface} goes to {name}, whose portal file does not list it"
                )
            bus_name = entry.get("DBusName", "")
            reason = activation_problem(root, bus_name)
            if reason:
                found.append(
                    f"{interface} goes to {name}, and nothing activates its bus name "
                    f"'{bus_name}' (/{DBUS_SERVICES}): {reason}"
                )
    if not [
        n for n in routes.get(FILE_CHOOSER, "").split(";") if n not in ("", "none")
    ]:
        found.append(
            f"/{PORTALS_CONF} gives {FILE_CHOOSER} no backend: every Open and Save of a "
            "Flatpak application fails (#144)"
        )
    return found


def user_unit_problems(root, unit, role):
    """Why the user unit cannot run as shipped: missing, NoNewPrivileges lifted or ExecStart
    replaced by a drop-in, or masked or replaced in a later unit directory."""
    path = root / USER_UNITS[0] / unit
    found = []
    if not path.is_file():
        found.append(f"/{USER_UNITS[0]}/{unit} is missing")
    else:
        unit_dropins = dropins(root, USER_UNITS, unit)
        files = [path] + unit_dropins
        last = [v for f in files for v in settings(f, "NoNewPrivileges")][-1:]
        if [v.lower() for v in last] not in (["1"], ["yes"], ["true"], ["on"]):  # systemd.syntax(7)
            found.append(
                f"/{USER_UNITS[0]}/{unit} with its drop-ins does not set NoNewPrivileges=true"
            )
        found += [
            f"/{f.relative_to(root)} overrides {role}'s ExecStart"
            for f in unit_dropins
            if assignments(f, "ExecStart")
        ]
    found += [
        f"/{d}/{unit} masks or replaces {role}'s unit"
        for d in USER_UNITS[1:]
        if os.path.lexists(root / d / unit)
    ]
    return found


def session_wants_problems(root, unit, why):
    """[why] when athanor-session.target does not want `unit`."""
    # systemd loads a wants link by its name, whatever it points to, except a link to /dev/null or
    # an empty file, which it ignores; the first directory's entry shadows the later ones.
    wants = [root / d / "athanor-session.target.wants" / unit for d in ("etc/systemd/user", USER_UNITS[0])]
    link = next((p for p in wants if os.path.lexists(p)), None)
    if link is None or is_masked(link.parent, unit):
        return [f"{unit} is not wanted by athanor-session.target: {why}"]
    return []


def a11y_problems(root):
    """The screen reader follows its key (doc_accessibility.md AX3, AX4): athanor-a11y's unit
    runs as shipped and the session target wants it, and Orca's unit runs as shipped with
    Athanor's drop-in."""
    found = user_unit_problems(root, A11Y, "the screen reader's watcher")
    found += session_wants_problems(root, A11Y, "the screen reader's key starts nothing")
    if not (root / ORCA_DROPIN).is_file():
        found.append(f"/{ORCA_DROPIN} is missing: Orca runs without Athanor's confinement")
    return found + user_unit_problems(root, ORCA, "the screen reader")


def allow_list_problems(root):
    """The compositor grants the session lock to athanor-lock's unit alone (LP3, LP18 step 3).
    An image without the compositor needs no list; one with it must grant the lock."""
    path = root / ALLOW_LIST
    if not path.is_file():
        if (root / COMPOSITOR).is_file():
            return [f"/{ALLOW_LIST} is missing: the compositor grants the session lock to no one"]
        return []
    lines = [
        line.split()
        for line in path.read_text().splitlines()
        if line.strip() and not line.strip().startswith("#")
    ]
    lockers = [tuple(words[:2]) for words in lines if SESSION_LOCK in words[2:]]
    found = [
        f"/{ALLOW_LIST} grants {SESSION_LOCK} to {' '.join(locker)}: only "
        f"{' '.join(LOCK_GRANT)} may lock the session"
        for locker in lockers
        if locker != LOCK_GRANT
    ]
    if LOCK_GRANT not in lockers:
        found.append(f"/{ALLOW_LIST} does not grant {' '.join(LOCK_GRANT)} {SESSION_LOCK}: the session cannot lock")
    return found


# What a drop-in may not do to the lock's environment: set it, or unset what the unit unsets,
# such as the catalogue of #1845; an empty UnsetEnvironment= empties the unit's whole list.
LOCK_ENVIRONMENT_KEYS = ("Environment", "EnvironmentFile", "PassEnvironment", "UnsetEnvironment")


def lock_problems(root):
    """athanor-lock is the session's locker (LP18 step 3): its unit runs as shipped, with no
    drop-in that sets or unsets its environment, neither its own nor one that systemd applies to
    every service (service.d) or to its name's prefix (athanor-.service.d), the session target
    wants it, and athanor-unlockd's socket
    is enabled with its template and the two PAM stacks, so the lock can unlock; the compositor
    grants it alone the session lock, and the old locker's supervisor is gone."""
    found = user_unit_problems(root, LOCK, "the lock")
    found += session_wants_problems(root, LOCK, "nothing locks the session")
    applied = [
        *dropins(root, USER_UNITS, "service"),
        *dropins(root, USER_UNITS, "athanor-.service"),
        *dropins(root, USER_UNITS, LOCK),
    ]
    for dropin in applied:
        if any(assignments(dropin, key) for key in LOCK_ENVIRONMENT_KEYS) or LOCK_CATALOG in dropin.read_text():
            found.append(
                f"/{dropin.relative_to(root)} sets or unsets the lock's environment: a process of "
                "the user could put its own text on the screen that takes the password (#1845)"
            )
    enabled = enabled_units(root)
    if UNLOCKD_SOCKET not in enabled:
        found.append(f"{UNLOCKD_SOCKET} is not enabled: the lock can never unlock")
    elif not any((root / d / UNLOCKD_SOCKET).is_file() for d in SYSTEM_UNITS):
        found.append(f"{UNLOCKD_SOCKET} is enabled but its unit file is missing")
    if not any((root / d / UNLOCKD_SERVICE).is_file() for d in SYSTEM_UNITS):
        found.append(f"/{SYSTEM_UNITS[0]}/{UNLOCKD_SERVICE} is missing: the lock can never unlock")
    found += [f"/{p} is missing: the lock can never unlock" for p in LOCK_PAM if not (root / p).is_file()]
    found += allow_list_problems(root)
    if os.path.lexists(root / SUPERVISOR):
        found.append(f"/{SUPERVISOR} is back: a second locker would race athanor-lock (#1826)")
    script = root / SESSION_SCRIPT
    if script.is_file() and SUPERVISOR in script.read_text():
        found.append(f"/{SESSION_SCRIPT} names {SUPERVISOR}: a second locker would race athanor-lock (#1826)")
    return found


def idle_problems(root):
    """athanor-idle is the session's only idle lock: its unit must run as shipped, be wanted by
    athanor-session.target, and be the one activation of org.freedesktop.ScreenSaver."""
    found = user_unit_problems(root, IDLE, "the idle daemon")
    found += session_wants_problems(root, IDLE, "nothing locks an idle session")
    # Matched on the Name= line, spaces around = allowed, as the Containerfile's grep does: an unrelated file the bus
    # would skip as malformed is not this check's to fail.
    owners = [
        service
        for d in SESSION_SERVICE_DIRS
        for service in sorted((root / d).glob("*.service"))
        if service.is_file()  # a dangling link is skipped, as the bus skips it
        and any(
            key.strip() == "Name" and sep and value.strip() == IDLE_BUS_NAME
            for key, sep, value in (
                line.partition("=") for line in service.read_bytes().decode(errors="replace").splitlines()
            )
        )
    ]
    expected = root / DBUS_SERVICES / f"{IDLE_BUS_NAME}.service"
    if owners != [expected]:
        listed = ", ".join(f"/{p.relative_to(root)}" for p in owners) or "no file"
        found.append(f"{IDLE_BUS_NAME} is activated by {listed}, not by athanor-idle's file alone")
    else:
        problem = activation_problem(root, IDLE_BUS_NAME)
        if problem:
            found.append(f"{IDLE_BUS_NAME}: {problem}")
        elif ini(expected).get("D-BUS Service", {}).get("SystemdService") != IDLE:
            found.append(f"{IDLE_BUS_NAME}'s activation file does not start {IDLE}")
    return found


def problems(root):
    found = [f"/{b} is missing" for b in BINARIES if not (root / b).is_file()]
    found += [
        f"/{s} is back: the greeter starts athanor-sulphur-session alone (#1602)"
        for s in RETIRED_SESSION
        if os.path.lexists(root / s)
    ]
    found += lock_problems(root)
    found += user_unit_problems(root, AGENT, "the agent")
    found += session_wants_problems(root, AGENT, "no polkit prompt is shown")
    found += user_unit_problems(root, OSD, "the on-screen display")
    found += session_wants_problems(root, OSD, "the power key powers off without asking")
    found += idle_problems(root)
    found += a11y_problems(root)
    helper = root / HELPER
    if not helper.is_file():
        found.append(f"/{HELPER} is missing")
    elif helper.stat().st_mode & stat.S_ISUID:
        found.append(
            f"/{HELPER} is setuid: the image carries polkit 126, not the forge's 127"
        )
    found += writable_problems(
        root,
        SYSTEM_UNITS,
        HELPER_SERVICE,
        TALLY_DIR,
        "/run",
        "no polkit prompt can authenticate",
        "pam_faillock fails every polkit prompt once the user has a tally (#144)",
    )
    found += retired_problems(root)
    if not (root / AUDIO_SCHEMA).is_file():
        found.append(f"/{AUDIO_SCHEMA} is missing: mono audio has no key")
    found += portal_problems(root)
    enabled = enabled_units(root)
    if HELPER_SOCKET not in enabled:
        found.append(
            f"{HELPER_SOCKET} is not enabled: no polkit prompt can authenticate"
        )
    elif not any((root / d / HELPER_SOCKET).is_file() for d in SYSTEM_UNITS):
        found.append(f"{HELPER_SOCKET} is enabled but its unit file is missing")
    if GREETER_DAEMON in enabled:
        found.append(
            f"{GREETER_DAEMON} is enabled: Athanor's greeter is greetd's, not COSMIC's"
        )
    return found


def key_values(path):
    """The `key=value` lines of a unit, a drop-in, a D-Bus activation file or a desktop entry,
    a line ending in a backslash joined to the next as systemd joins it. A comment line is
    skipped, inside a continuation too, where the continued line joins what follows it
    (systemd.syntax(7)). Raises OSError when the file cannot be read."""
    text = path.read_text(encoding="utf-8", errors="replace")
    pairs, held = [], ""
    for line in text.splitlines():
        if line.lstrip().startswith(("#", ";")):
            continue
        if line.endswith("\\"):
            held += line[:-1] + " "
            continue
        key, sep, value = (held + line).partition("=")
        held = ""
        if sep:
            pairs.append((key.strip(), value.strip()))
    if held:
        key, sep, value = held.partition("=")
        if sep:
            pairs.append((key.strip(), value.strip()))
    return pairs


def runs_retired(command):
    """Whether a command line runs the retired daemon, by path or by name: its words split as a
    shell splits them, quotes removed and `;`, `&&` or `|` apart, and a word that is itself a
    command line, such as the argument of `sh -c`, read the same way."""
    lexer = shlex.shlex(command, posix=True, punctuation_chars=True)
    lexer.whitespace_split = True
    try:
        words = list(lexer)
    except ValueError:  # an unclosed quote: the words as they stand
        words = command.split()
    return any(
        os.path.basename(word) == RETIRED or (len(word.split()) > 1 and runs_retired(word))
        for word in words
    )


def retired_problems(root):
    """What would start cosmic-settings-daemon, retired at SD22 step 8: its user unit, a
    want or requirement of it (a line of a unit or a drop-in, or a link in a `.wants`,
    `.requires` or `.upholds` directory), another unit that runs it, a session D-Bus
    activation file naming its unit or running it, and an autostart entry running it. A mask,
    a link to /dev/null, is no unit file. A file that cannot be read is a problem of its own:
    what it would start is unknown."""
    why = f"{RETIRED} was retired at SD22 step 8"
    found = []

    def pairs(path):
        if path.is_symlink() and not path.exists():
            return []  # a dangling link starts nothing
        try:
            return key_values(path)
        except OSError as err:
            found.append(f"/{path.relative_to(root)} cannot be read ({err.strerror or err}): whether it starts {RETIRED} is unknown")
            return []

    for d in USER_UNITS:
        base = root / d
        if (base / RETIRED_UNIT).is_file():
            found.append(f"/{d}/{RETIRED_UNIT} is present: {why}")
        if not base.is_dir():
            continue
        for path in sorted(base.rglob("*")):
            rel = path.relative_to(root)
            if path.name == RETIRED_UNIT and path.parent.suffix in STARTING_DIRS:
                found.append(f"/{rel} pulls in {RETIRED_UNIT}: {why}")
            elif path.is_file() and not path.is_symlink():
                for key, value in pairs(path):
                    if key in STARTING and RETIRED_UNIT in value.split():
                        found.append(f"/{rel} has {key}={RETIRED_UNIT}: {why}")
                    elif key in RUNNING and path.name != RETIRED_UNIT and runs_retired(value):
                        found.append(f"/{rel} runs {RETIRED} in {key}=: {why}")
    for d in SESSION_SERVICE_DIRS:
        for path in sorted((root / d).glob("*.service")):
            for key, value in pairs(path):
                if (key == "SystemdService" and value == RETIRED_UNIT) or (
                    key == "Exec" and runs_retired(value)
                ):
                    found.append(
                        f"/{path.relative_to(root)} activates {RETIRED} on the bus: {why}"
                    )
    for path in sorted((root / AUTOSTART).glob("*.desktop")):
        if any(
            key in ("Exec", "TryExec") and runs_retired(value)
            for key, value in pairs(path)
        ):
            found.append(f"/{path.relative_to(root)} starts {RETIRED} at login: {why}")
    return found


def usbguard_problems(root, sources=USBGUARD_SOURCES, owner=(0, 0)):
    """usbguard-daemon reads Athanor's configuration and policy (#1948). The daemon refuses to
    start on a file with group or other bits; OWNER is (uid, gid), root's but in the tests."""
    found = []
    for name in USBGUARD_FILES:
        rel = f"/etc/usbguard/{name}"
        path = root / "etc/usbguard" / name
        if not path.is_file():
            found.append(f"{rel} is missing")
            continue
        info = path.stat()
        source = sources / name
        if path.read_bytes() != source.read_bytes():
            found.append(
                f"{rel} differs from Athanor's ({info.st_size} bytes against "
                f"{source.stat().st_size}): usbguard-daemon runs on another configuration"
            )
        mode = stat.S_IMODE(info.st_mode)
        if mode != 0o600:
            found.append(f"{rel} has mode {mode:04o}, not 0600")
        if (info.st_uid, info.st_gid) != owner:
            found.append(f"{rel} is owned by {info.st_uid}:{info.st_gid}, not root")
    return found


def usbguard_start_problems(root):
    """The drop-in repeats the package's ExecStart=, so a change of the package's must reach it."""
    commands = []
    for rel in (USBGUARD_UNIT, USBGUARD_DROP_IN):
        path = root / rel
        if not path.is_file():
            return [f"/{rel} is missing"]
        lines = path.read_text().splitlines()
        commands.append([line for line in lines if line.startswith("ExecStart=")])
    package, athanor = commands
    configuration = "/etc/usbguard/usbguard-daemon.conf"
    wanted = [line.replace(configuration, "${ATHANOR_USBGUARD_CONF}") for line in package]
    if wanted == package or athanor != ["ExecStart=", *wanted]:
        return [f"/{USBGUARD_DROP_IN} starts {athanor}, the package's unit {package}"]
    return []


def schema_problems(schema_dir=SCHEMA_DIR):
    """glib-compile-schemas --strict --dry-run must accept schema_dir, and the memory backend
    must read the vendor defaults back from it: a key of an override that the schemas no longer
    have fails the whole compile, silently in the image build."""
    try:
        compile_run = subprocess.run(
            ["glib-compile-schemas", "--strict", "--dry-run", schema_dir],
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError as e:
        return [f"glib-compile-schemas cannot run in the image: {e}"]
    if compile_run.returncode:
        return [
            f"glib-compile-schemas --strict --dry-run {schema_dir} fails, so the image has "
            f"no usable gschemas.compiled: {compile_run.stderr.strip()}"
        ]
    env = dict(os.environ, GSETTINGS_BACKEND="memory", GSETTINGS_SCHEMA_DIR=schema_dir)
    found = []
    for schema, key, expected in SCHEMA_DEFAULTS:
        try:
            read = subprocess.run(
                ["gsettings", "get", schema, key],
                capture_output=True,
                text=True,
                check=False,
                env=env,
            )
        except OSError as e:
            return found + [f"gsettings cannot run in the image: {e}"]
        value = read.stdout.strip()
        if read.returncode or value != expected:
            found.append(
                f"gsettings get {schema} {key} gives "
                f"{value or read.stderr.strip()!r}, not {expected}"
            )
    return found


def font_cache_problems(font_dir=FONT_DIR):
    """Every directory under font_dir must be one that fc-cache, run in the C locale by a user who
    cannot write the cache, as the greeter cannot, reports with a valid cache: root would write a
    missing cache before reporting it valid, and an empty or reworded report leaves every
    directory a finding."""
    try:
        run = subprocess.run(
            ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
             "fc-cache", "--system-only", "--verbose"],
            capture_output=True,
            text=True,
            check=False,
            env={"PATH": os.environ["PATH"], "HOME": "/nonexistent", "LC_ALL": "C"},
        )
    except OSError as e:
        return [f"fc-cache cannot run in the image: {e}"]
    if run.returncode:
        return [f"fc-cache --system-only --verbose as nobody fails: {run.stderr.strip()}"]
    valid = {
        line.split(FONT_CACHE_VALID)[0]
        for line in run.stdout.splitlines()
        if FONT_CACHE_VALID in line
    }
    root = pathlib.Path(font_dir)
    dirs = sorted(str(d) for d in (root, *root.rglob("*")) if d.is_dir())
    if not dirs:
        return [f"{font_dir} holds no font directory"]
    return [
        f"{d} has no valid system font cache: a program with no writable cache rescans it at each start"
        for d in dirs
        if d not in valid
    ]


def main(argv):
    if len(argv) > 2:
        print(__doc__, file=sys.stderr)
        return 2
    root = pathlib.Path(argv[1] if len(argv) == 2 else "/")
    found = problems(root) + usbguard_problems(root) + usbguard_start_problems(root)
    if root.resolve() == pathlib.Path("/"):
        found += schema_problems() + font_cache_problems()
    for line in found:
        print(line, file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
