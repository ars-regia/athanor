#!/usr/bin/python3
"""compositor_e2e.py - package 2a in the rig: athanor-sulphur-client against the
cosmic-comp of a scene, through its cc-probe example. Two windows of our own
(cc_window.py) are the subjects. The same probe against the parent sway, which offers
none of the COSMIC globals, must fail each request with an error and never crash. The
client run from calloop (cc-launch: a plain Wayland connection, GLib's main context in a
calloop loop) reads the output from wl_output and launches a desktop entry behind a
security context, through fake_systemd.py. Under RIG_COMPOSITOR=athanor the probe runs
against athanor-sulphur instead, as its rig unit (rig-cc-probe.service, which
rig-privileged-clients grants the toplevel list, athanor_toplevel_manager_v1,
athanor_toplevel_actions_v1, the workspaces and athanor_workspace_tiling_manager_v1), and
outside that unit sees no window; there its Launcher opener calls athanor-launcher's
os.athanor.Launcher1 and its application library opener athanor-library's os.athanor.Library1
(doc_own_stack.md, decision 28; doc_launcher.md, LA12 stage 1), here a fake that owns the name. There
too a client run as the shipped allow-list's athanor-lock line keeps the session lock when it
turns non-dumpable after connecting, and is denied it when non-dumpable before (D42, #1400;
dumpable_client.py). Runs as the scene's RIG_HOLD; checks every expectation and exits 1 if any
does not hold.
"""

import json
import os
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

PROBE = "/out/bin/cc-probe"
IN_UNIT = Path(__file__).resolve().parent / "in-unit.sh"
LAUNCH = "/out/bin/cc-launch"
WINDOW = Path(__file__).resolve().parent / "cc_window.py"
FAKE_SYSTEMD = Path(__file__).resolve().parent / "fake_systemd.py"
DUMPABLE_CLIENT = Path(__file__).resolve().parent / "dumpable_client.py"
# What an application behind the security context must not see (doc_bar.md, BR2).
PRIVILEGED = set(
    (Path(__file__).resolve().parent / "forbidden-globals.txt").read_text(encoding="utf-8").split()
)
FIRST, SECOND = "org.athanor.CcWindow1", "org.athanor.CcWindow2"
# athanor-launcher's or athanor-library's bus interface (doc_launcher.md, LA8), faked under the
# name of its first argument: "ready" once the name is owned, then "Show" on each call; with the
# second argument "silent" it never answers.
FAKE_SHOW = """
from gi.repository import Gio, GLib
import sys
NAME = sys.argv[1]
NODE = Gio.DBusNodeInfo.new_for_xml(
    f'<node><interface name="{NAME}"><method name="Show"/></interface></node>')
def call(connection, sender, path, interface, method, parameters, invocation):
    print(method, flush=True)
    if sys.argv[2:] != ["silent"]:
        invocation.return_value(None)
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
bus.register_object("/" + NAME.replace(".", "/"), NODE.interfaces[0], call, None, None)
reply = bus.call_sync("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                      "RequestName", GLib.Variant("(su)", (NAME, 4)), None,
                      Gio.DBusCallFlags.NONE, -1, None)
if reply.unpack()[0] != 1:
    raise SystemExit(f"{NAME} is owned by another process")
print("ready", flush=True)
GLib.MainLoop().run()
"""
failures = []


def probe(*steps, display=None, unit=False):
    """Runs cc-probe, with `unit` as rig-cc-probe.service, or as the unit `unit` names; returns
    its exit code and its JSON lines."""
    env = dict(os.environ)
    if display:
        env["WAYLAND_DISPLAY"] = display
    command = [str(IN_UNIT), "rig-cc-probe.service" if unit is True else unit, PROBE] if unit else [PROBE]
    run = subprocess.run([*command, *steps], env=env, capture_output=True, text=True, timeout=60)
    lines = [json.loads(line) for line in run.stdout.splitlines() if line.startswith("{")]
    if run.stderr.strip():
        print(run.stderr.strip(), file=sys.stderr)
    return run.returncode, lines


def expect(what, holds, lines):
    print(("ok   " if holds else "FAIL ") + what)
    if not holds:
        failures.append(what)
        for line in lines:
            print("     " + json.dumps(line), file=sys.stderr)


def line_within(process, seconds):
    """The next line of the process's output, stripped, or None when none comes in time."""
    ready = select.select([process.stdout], [], [], seconds)[0]
    return process.stdout.readline().strip() if ready else None


def open_opener(opener):
    """cc-probe's opener in its unit: its exit code, its lines and its seconds."""
    started = time.monotonic()
    code, lines = probe("open", opener, unit=True)
    return code, lines, time.monotonic() - started


def errors_of(lines):
    return [line["error"] for line in lines if "error" in line]


def snapshot(lines):
    return next((line["snapshot"] for line in lines if "snapshot" in line), {})


def events(lines, kind):
    return [line["event"][kind] for line in lines if kind in line.get("event", {})]


def sway_display():
    """The parent's socket: the Wayland socket of the scene that is not cosmic-comp's."""
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    sockets = sorted(p.name for p in runtime.iterdir() if re.fullmatch(r"wayland-\d+", p.name))
    return next(name for name in sockets if name != os.environ["WAYLAND_DISPLAY"])


def globals_of(text):
    return set(re.findall(r"interface: '(\w+)'", text))


def launch():
    main = globals_of(subprocess.run(["wayland-info"], capture_output=True, text=True,
                                     timeout=30).stdout)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        log, seen = tmp / "systemd.log", tmp / "globals.txt"
        apps = tmp / "data" / "applications"
        apps.mkdir(parents=True)
        (apps / "org.athanor.CcLaunch.desktop").write_text(
            "[Desktop Entry]\nType=Application\nName=Context probe\n"
            f'Exec=sh -c "wayland-info > {seen}"\n', encoding="utf-8")
        fake = subprocess.Popen(["python3", str(FAKE_SYSTEMD), str(log)], stdout=subprocess.PIPE,
                                text=True)
        try:
            expect("fake_systemd.py owns its name", fake.stdout.readline().strip() == "ready", [])
            env = dict(os.environ, XDG_DATA_HOME=str(tmp / "data"))
            run = subprocess.run([LAUNCH, "org.athanor.CcLaunch.desktop"], env=env,
                                 capture_output=True, text=True, timeout=60)
            if run.stderr.strip():
                print(run.stderr.strip(), file=sys.stderr)
            lines = [json.loads(line) for line in run.stdout.splitlines() if line.startswith("{")]
            result = lines[0] if lines else {}
            expect("cc-launch: the output is read from wl_output",
                   run.returncode == 0
                   and result.get("outputs") == [{"connector": "WINIT-0", "width": 1280, "height": 800}],
                   lines)
            expect("cc-launch: the desktop entry starts in its own unit",
                   re.fullmatch(r"app-athanor-org\.athanor\.CcLaunch@[0-9a-f]{32}\.service",
                                result.get("launched", "")) is not None, lines)
            deadline = time.monotonic() + 20
            entries = []
            while time.monotonic() < deadline and not any("exited" in e for e in entries):
                time.sleep(0.2)
                entries = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]
            units = [e for e in entries if "unit" in e]
            expect("cc-launch: the unit holds the context's descriptor and its own socket",
                   len(units) == 1 and units[0]["fds"] == 1
                   and any(re.fullmatch(r"WAYLAND_DISPLAY=/.+/athanor/[0-9a-f]{32}/wayland", pair)
                           for pair in units[0]["environment"]), entries)
            context = globals_of(seen.read_text(encoding="utf-8")) if seen.exists() else set()
            expect("cc-launch: the application sees fewer globals, none privileged",
                   bool(context) and context < main and not context & PRIVILEGED,
                   [{"main": sorted(main), "context": sorted(context)}])
        finally:
            fake.terminate()
            fake.wait(timeout=10)


def cosmic_comp():
    second = subprocess.Popen(["python3", str(WINDOW), "2"], stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL)
    code, lines = probe("watch", "2", "snapshot")
    state = snapshot(lines)
    apps = {window["app_id"] for window in state.get("windows", [])}
    expect("both windows are listed", code == 0 and {FIRST, SECOND} <= apps, lines)
    active = [w for w in state.get("workspaces", []) if w["active"]]
    expect("one active workspace, floating, on WINIT-0",
           len(active) == 1 and active[0]["tiling"] == "Floating" and active[0]["output"] == "WINIT-0",
           lines)
    expect("the seeded layouts are named in group order",
           state.get("keyboard_layouts") == ["English (US)", "Italian"], lines)
    expect("accessibility is read", state.get("accessibility") is not None, lines)
    expect("cosmic-comp is not the own compositor", state.get("own_compositor") is False, lines)
    expect("the output has its connector and logical size",
           state.get("outputs") == [{"connector": "WINIT-0", "width": 1280, "height": 800}], lines)

    code, lines = probe("minimize", FIRST, "unminimize", FIRST, "activate", SECOND, "activate", FIRST)
    changed = [w for w in events(lines, "window_changed") if w["app_id"] == FIRST]
    expect("minimize, unminimize and activate arrive as window changes",
           code == 0 and any(w["minimized"] for w in changed)
           and any(not w["minimized"] and w["activated"] for w in changed), lines)

    code, lines = probe("react", FIRST, "minimize", FIRST, "watch", "1")
    changed = [w["minimized"] for w in events(lines, "window_changed") if w["app_id"] == FIRST]
    expect("a handler that acts from inside the callback works",
           code == 0 and {"reacted": True} in lines and True in changed and changed[-1:] == [False], lines)

    # Another reader (here roundtrips on the connection's own queue) empties the socket after
    # moving the client's events into its queue: they must still arrive, with no further
    # traffic to wake anyone.
    code, lines = probe("drain", "minimize", FIRST, "watch", "1")
    changed = [w["minimized"] for w in events(lines, "window_changed") if w["app_id"] == FIRST]
    restored, _ = probe("unminimize", FIRST)
    expect("events another reader queued for the client are delivered",
           code == 0 and True in changed and restored == 0, lines)

    code, lines = probe("tiling", "on", "tiling", "off")
    tiling = [w["tiling"] for w in events(lines, "workspace_changed")]
    expect("tiling on and off arrive as workspace changes", code == 0 and tiling == ["Tiled", "Floating"],
           lines)

    code, lines = probe("group", "1", "group", "0")
    expect("the keyboard group follows", code == 0 and events(lines, "keyboard_group") == [1, 0], lines)

    code, lines = probe("magnifier", "on", "magnifier", "off", "filter", "greyscale", "filter", "none")
    a11y = events(lines, "accessibility")
    expect("magnifier and screen filter arrive as accessibility changes",
           code == 0 and any("magnifier: true" in a for a in a11y) and any("Greyscale" in a for a in a11y)
           and a11y[-1:] == ["Accessibility { magnifier: false, inverted: false, filter: None, latched: 0, locked: 0 }"], lines)

    code, lines = probe("close", SECOND, "watch", "2", "snapshot")
    apps = {window["app_id"] for window in snapshot(lines).get("windows", [])}
    expect("close removes the window", code == 0 and events(lines, "window_removed")
           and SECOND not in apps and FIRST in apps, lines)
    second.wait(timeout=10)


def athanor():
    second = subprocess.Popen(["python3", str(WINDOW), "2"], stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL)
    code, lines = probe("watch", "2", "snapshot", unit=True)
    windows = snapshot(lines).get("windows", [])
    expect("athanor: both windows are listed, each on headless-0",
           code == 0 and {w["app_id"] for w in windows} == {FIRST, SECOND}
           and all(w["outputs"] == ["headless-0"] for w in windows), lines)
    expect("athanor: the shell's client knows the own compositor",
           snapshot(lines).get("own_compositor") is True, lines)

    # The Launcher opener calls athanor-launcher, not cosmic-launcher (decision 28), and the
    # application library opener athanor-library, not cosmic-app-library (LA12 stage 1). Each
    # fails with a readable error, never falling back to the COSMIC component: at once when
    # nothing owns or activates the name (the rig has no activation file for it), and within
    # the call's 5-second bound when the owner never answers, where the bus alone would wait 25
    # seconds. "At once" is the bus's own refusal, not the bound's "did not answer": a duration
    # would also time the unit's start.
    for opener, name, program in (("launcher", "os.athanor.Launcher1", "athanor-launcher"),
                                  ("app-library", "os.athanor.Library1", "athanor-library")):
        code, lines, took = open_opener(opener)
        absent = errors_of(lines)
        expect(f"athanor: without {name} the {opener} opener fails at once, naming it",
               code == 1 and len(absent) == 1 and name in absent[0]
               and "did not answer" not in absent[0], lines + [{"seconds": round(took, 1)}])
        for mode in ("answering", "silent"):
            fake = subprocess.Popen(["python3", "-c", FAKE_SHOW, name, mode],
                                    stdout=subprocess.PIPE, text=True)
            try:
                expect(f"athanor: the {mode} fake {program} owns its name",
                       line_within(fake, 5) == "ready", [])
                code, lines, took = open_opener(opener)
                called = line_within(fake, 5)
                if mode == "answering":
                    expect(f"athanor: the {opener} opener calls {name}'s Show",
                           code == 0 and called == "Show", lines)
                else:
                    silent = errors_of(lines)
                    expect(f"athanor: a silent {name} fails the {opener} opener within its bound",
                           code == 1 and called == "Show" and took < 9 and len(silent) == 1
                           and "did not answer" in silent[0], lines + [{"seconds": round(took, 1)}])
            finally:
                fake.terminate()
                fake.wait(timeout=10)

    # The state goes out per frame as a diff: each action has a frame of its own.
    code, lines = probe("minimize", FIRST, "watch", "1", "unminimize", FIRST, "watch", "1",
                        "activate", SECOND, "watch", "1", "activate", FIRST, "watch", "1", unit=True)
    first = [w for w in events(lines, "window_changed") if w["app_id"] == FIRST]
    second_changes = [w for w in events(lines, "window_changed") if w["app_id"] == SECOND]
    expect("athanor: minimize, unminimize and activate arrive as window changes",
           code == 0 and any(w["minimized"] for w in first)
           and any(not w["minimized"] and w["activated"] for w in first)
           and any(w["activated"] for w in second_changes), lines)

    code, lines = probe("close", SECOND, "watch", "2", "snapshot", unit=True)
    apps = {window["app_id"] for window in snapshot(lines).get("windows", [])}
    expect("athanor: close removes the window", code == 0 and events(lines, "window_removed")
           and SECOND not in apps and FIRST in apps, lines)
    second.wait(timeout=10)

    # The layouts come from the seeded keyboard.toml of the preference store.
    code, lines = probe("snapshot", unit=True)
    state = snapshot(lines)
    expect("athanor: the seeded layouts are named in group order, the first one active",
           code == 0 and state.get("keyboard_layouts") == ["English (US)", "Italian"]
           and state.get("keyboard_group") == 0, lines)
    code, lines = probe("group", "1", "group", "0", unit=True)
    expect("athanor: the keyboard group follows",
           code == 0 and events(lines, "keyboard_group") == [1, 0], lines)

    # The bar's tiling switch: the probe watches the tiling as the bar does, and reads and sets
    # it through athanor_workspace_tiling_v1 (doc_own_stack.md OS5, the tiling plan's D12). The
    # watch's first state arrives as a change of its own, before the toggle's.
    code, lines = probe("watch", "1", "snapshot", "tiling", "on", "tiling", "off", unit=True)
    active = [w for w in snapshot(lines).get("workspaces", []) if w["active"]]
    expect("athanor: the active workspace is floating, on headless-0",
           code == 0 and len(active) == 1 and active[0]["tiling"] == "Floating"
           and active[0]["output"] == "headless-0", lines)
    tiling = [w["tiling"] for w in events(lines, "workspace_changed")]
    expect("athanor: tiling on and off arrive as workspace changes",
           code == 0 and tiling.count("Tiled") == 1 and tiling[-2:] == ["Tiled", "Floating"], lines)

    # The store's writer writes a temporary file beside the old one and renames it over it.
    config = Path(os.environ["XDG_CONFIG_HOME"]) / "athanor/sulphur/keyboard/keyboard.toml"
    seeded = config.read_text()
    renamed = seeded.replace('layout = "us,it"\nvariant = ","', 'layout = "us,it,de"\nvariant = ",,"')
    for text, want in ((renamed, ["English (US)", "Italian", "German"]),
                       (seeded, ["English (US)", "Italian"])):
        # The probe is connected, its snapshot printed, before the file changes: a client that
        # connects after the change reads the new keymap at connect, and sends no event for it.
        watcher = subprocess.Popen([str(IN_UNIT), "rig-cc-probe.service", PROBE, "snapshot",
                                    "watch", "3"], stdout=subprocess.PIPE, text=True)
        first = watcher.stdout.readline()
        swap = config.with_name(".keyboard.toml.new")
        swap.write_text(text)
        swap.rename(config)
        rest, _ = watcher.communicate(timeout=60)
        lines = [json.loads(line) for line in (first + rest).splitlines() if line.startswith("{")]
        layouts = events(lines, "keyboard_layouts")
        expect(f"athanor: a live change of keyboard.toml gives {', '.join(want)}",
               watcher.returncode == 0 and layouts[-1:] == [want], lines)

    # The manager's own refusal of an ungranted client is compositor-globals'.
    code, lines = probe("snapshot")
    expect("athanor: outside its unit the probe sees no window, nor the own compositor",
           code == 0 and snapshot(lines).get("windows") == []
           and snapshot(lines).get("own_compositor") is False, lines)
    code, lines = probe("group", "1")
    errors = [line["error"] for line in lines if "error" in line]
    expect("athanor: outside its unit the keyboard group is refused",
           code == 1 and len(errors) == 1
           and "does not offer athanor_keyboard_group_manager_v1" in errors[0], lines)
    # A line of the allow-list names rig-user-cc-probe.service too, which fake_systemd.py answers
    # as a unit the user defined under ~/.config/systemd/user: the origin check refuses it, so
    # the probe there is granted nothing, and the compositor says why (OS4, #1560).
    code, lines = probe("snapshot", unit="rig-user-cc-probe.service")
    expect("athanor: in a unit the user defined the probe sees no window, nor the own compositor",
           code == 0 and snapshot(lines).get("windows") == []
           and snapshot(lines).get("own_compositor") is False, lines)
    log = Path(f"/out/{os.environ.get('RIG_TAG', 'scene')}-compositor.log").read_text(encoding="utf-8")
    expect("athanor: the origin check refused the unit the user defined, by its file",
           "rig-user-cc-probe.service is defined by" in log and "/.config/systemd/user/" in log, [])
    dumpable()


def dumpable():
    """D42 (#1400): Sulphur reads a client's /proc/<pid>/exe when it connects, which the kernel
    refuses once the process is not dumpable. A client run as the shipped allow-list's
    athanor-lock line (dumpable_client.py) that turns non-dumpable after its first roundtrip,
    as athanor-lock does in Sal's Application::start, keeps the session lock; the same client
    non-dumpable before it connects is not identified, and is offered no session lock."""
    log = Path(f"/out/{os.environ.get('RIG_TAG', 'scene')}-compositor.log")
    unread = "a client's identity cannot be read"
    with tempfile.TemporaryDirectory() as tmp:
        # in-unit.sh installs the copy at /usr/bin/athanor-lock, the line's very file.
        interpreter = Path(tmp) / "athanor-lock"
        shutil.copy2(os.path.realpath(sys.executable), interpreter)
        for mode, granted in (("after", True), ("before", False)):
            before = log.read_text(encoding="utf-8").count(unread)
            run = subprocess.run([str(IN_UNIT), "athanor-lock.service", str(interpreter), "-B",
                                  str(DUMPABLE_CLIENT), mode], capture_output=True, text=True,
                                 timeout=60)
            lines = [json.loads(line) for line in run.stdout.splitlines() if line.startswith("{")]
            seen = lines[0] if run.returncode == 0 and len(lines) == 1 else {}
            if run.stderr.strip():
                print(run.stderr.strip(), file=sys.stderr)
            refused = log.read_text(encoding="utf-8").count(unread) - before
            expect(f"athanor: athanor-lock non-dumpable {mode} connecting is served, "
                   "from /usr/bin/athanor-lock",
                   seen.get("executable") == "/usr/bin/athanor-lock" and seen.get("dumpable") == 0
                   and "wl_compositor" in seen.get("globals", []), lines)
            word = "offered" if granted else "not offered"
            expect(f"athanor: athanor-lock non-dumpable {mode} connecting is {word} the session lock",
                   ("ext_session_lock_manager_v1" in seen.get("globals", [])) is granted, lines)
            expect(f"athanor: athanor-lock non-dumpable {mode} connecting has its identity "
                   + ("read" if granted else "unreadable, as the compositor logs"),
                   refused == (0 if granted else 1), lines)


def sway():
    display = sway_display()
    code, lines = probe("snapshot", display=display)
    state = snapshot(lines)
    # sway 1.12 serves ext-workspace-v1, so its workspaces are listed (sway 1.11 listed none);
    # what it cannot give is COSMIC's tiling state.
    expect("sway: the snapshot has no COSMIC state",
           code == 0 and state.get("accessibility") is None and state.get("keyboard_layouts") == []
           and state.get("workspaces") and state.get("own_compositor") is False
           and all(workspace["tiling"] is None for workspace in state["workspaces"]), lines)
    refusals = {
        ("tiling", "on"): "does not offer zcosmic_workspace_manager_v2",
        ("group", "1"): "does not offer athanor_keyboard_group_manager_v1",
        ("magnifier", "on"): "does not offer an accessibility manager",
    }
    windows = state.get("windows", [])
    if windows:
        refusals[("activate", windows[0]["app_id"])] = "does not offer athanor_toplevel_actions_v1"
    expect("sway: the nested compositor's window is listed", bool(windows), lines)
    for steps, reason in refusals.items():
        code, lines = probe(*steps, display=display)
        errors = [line["error"] for line in lines if "error" in line]
        expect(f"sway: {' '.join(steps)} is refused ({reason})",
               code == 1 and len(errors) == 1 and reason in errors[0], lines)


# athanor-sulphur runs without a parent sway.
if os.environ.get("RIG_COMPOSITOR") == "athanor":
    athanor()
else:
    cosmic_comp()
    launch()
    sway()
sys.exit(1 if failures else 0)
