#!/usr/bin/python3
"""toolkit_solid_check.py - athanor-sal's solid-colour layer surface (Shell::open_solid_layer),
the polkit agent's dimmed overlay, under athanor-sulphur on its headless backend.

Runs inside the rig. Starts athanor-sulphur with one 1280x800 output, then with two 3840x2160
outputs, and under each `athanor-sal-solid` with WAYLAND_DEBUG, which opens one solid layer
surface per output. The client's own trace must hold, for each output, one live surface whose
buffer is a wp_single_pixel_buffer_v1 of the example's colour, premultiplied, that its viewport
maps to the output's size, with an empty input region, and no shared-memory buffer at all. The
client's peak resident memory (VmHWM) on the two large outputs may exceed the one on the small
output by at most GROWTH_KIB: what a solid surface costs does not grow with the resolution or the
number of outputs. A line on the client's input then closes every surface with Shell::close: each
one's viewport and buffer, then its role, then its wl_surface must be destroyed once, nothing sent
on them after, and the client not told. Last, under sway, which removes outputs, an output
unplugged takes its surface the same way, reported once through Application::closed.
"""

import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path

from toolkit_layer_check import GET, OUTPUT_NAME, WL_SURFACE, live_surfaces, sway, until
from toolkit_picture_check import (
    ATTACH,
    DESTINATION,
    INPUT_REGION,
    REGION_ADD,
    VIEWPORT,
)

COMPOSITOR = "/out/bin/athanor-sulphur"
CLIENT = "/out/bin/athanor-sal-solid"
SOLID = "athanor-sal-solid"
# The example's colour, straight alpha (examples/solid.rs).
COLOUR = (0x81, 0x3D, 0x9C, 0x80)
# zwlr_layer_shell_v1.layer.bottom, which athanor-sulphur grants every client.
BOTTOM = 1
# One 3840x2160 buffer in shared memory is 32 MiB; a run's own noise is under 1 MiB.
GROWTH_KIB = 8192
LISTENING = re.compile(r"listening.*\"(wayland-\d+)\"")
PIXEL_BUFFER = re.compile(
    r"-> wp_single_pixel_buffer_manager_v1#\d+\.create_u32_rgba_buffer"
    r"\(new id wl_buffer#(\d+), (\d+), (\d+), (\d+), (\d+)\)"
)
SHM_BUFFER = re.compile(r"-> wl_shm_pool#\d+\.create_buffer\(")
CREATE_REGION = re.compile(r"-> wl_compositor#\d+\.create_region\(new id wl_region#(\d+)\)")
CLOSED = re.compile(r"\] zwlr_layer_surface_v1#(\d+)\.closed\(\)")


def premultiplied(colour):
    """`colour` as create_u32_rgba_buffer takes it: premultiplied, 0..=255 scaled to 0..=2^32-1."""
    r, g, b, a = colour
    return tuple(
        round(c * by * 0xFFFFFFFF / 255**2)
        for c, by in ((r, a), (g, a), (b, a), (a, 255))
    )


def solids(lines):
    """The live solid surfaces: {wl_surface id: state}, the state a dict of the output the
    client's wl_output last named before the surface was created, its layer, the values of its
    last attached single-pixel buffer, its viewport's last destination, whether its input region
    is set and empty, and whether the compositor closed it."""
    live = set(live_surfaces(lines, SOLID))
    # {wl_region id: whether it was given a rectangle since it was created}, judged when a
    # surface takes it: the adds come before set_input_region, and an id may be used again.
    names, roles, buffers, viewports, added, seen = {}, {}, {}, {}, {}, {}
    for line in lines:
        if m := OUTPUT_NAME.search(line):
            names[m[1]] = m[2]
        elif m := GET.search(line):
            if m[4] == SOLID and m[1] in live:
                surface = WL_SURFACE.search(line)[1]
                roles[m[1]] = surface
                seen[surface] = {
                    "output": names.get(m[2]),
                    "layer": int(m[3]),
                    "buffer": None,
                    "destination": None,
                    "empty_input": None,
                    "closed": False,
                }
        elif m := PIXEL_BUFFER.search(line):
            buffers[m[1]] = tuple(int(v) for v in m.groups()[1:])
        elif (m := ATTACH.search(line)) and m[1] in seen:
            seen[m[1]]["buffer"] = buffers.get(m[2])
        elif m := VIEWPORT.search(line):
            viewports[m[1]] = m[2]
        elif (m := DESTINATION.search(line)) and viewports.get(m[1]) in seen:
            seen[viewports[m[1]]]["destination"] = (int(m[2]), int(m[3]))
        elif m := CREATE_REGION.search(line):
            added[m[1]] = False
        elif m := REGION_ADD.search(line):
            added[m[1]] = True
        elif (m := INPUT_REGION.search(line)) and m[1] in seen:
            seen[m[1]]["empty_input"] = not added.get(m[2], False)
        elif (m := CLOSED.search(line)) and m[1] in roles:
            seen[roles[m[1]]]["closed"] = True
    return seen


def problems(lines, outputs):
    """Why the trace does not show one solid surface per output of `outputs`, {name: (w, h)}: a
    list, empty when it does."""
    found = []
    if any(SHM_BUFFER.search(line) for line in lines):
        found.append("a shared-memory buffer")
    seen = solids(lines)
    for name, size in outputs.items():
        on = [s for s in seen.values() if s["output"] == name]
        if len(on) != 1:
            found.append(f"{name}: {len(on)} solid surfaces")
            continue
        state = on[0]
        if state["layer"] != BOTTOM:
            found.append(f"{name}: layer {state['layer']}")
        if state["closed"]:
            found.append(f"{name}: closed by the compositor")
        if state["empty_input"] is not True:
            found.append(f"{name}: an input region that is not empty")
        if state["buffer"] != premultiplied(COLOUR):
            found.append(
                f"{name}: a buffer of {state['buffer']}, not {premultiplied(COLOUR)}"
            )
        if state["destination"] != size:
            found.append(f"{name}: a viewport of {state['destination']}, not {size}")
    return found


def peak_kib(pid):
    """VmHWM of `pid`, in KiB."""
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("VmHWM:"):
            return int(line.split()[1])
    raise SystemExit(f"toolkit_solid_check: no VmHWM for {pid}")


def objects(lines):
    """Every solid surface the client created, in order: a dict of the ids of its
    zwlr_layer_surface_v1, wl_surface, wp_viewport and single-pixel wl_buffer, the output the
    client's wl_output last named before it, and the trace line it was created on."""
    names, viewports, made = {}, {}, []
    for i, line in enumerate(lines):
        if m := OUTPUT_NAME.search(line):
            names[m[1]] = m[2]
        elif m := VIEWPORT.search(line):
            viewports[m[2]] = m[1]
        elif (m := GET.search(line)) and m[4] == SOLID:
            surface = WL_SURFACE.search(line)[1]
            made.append(
                {
                    "layer": f"zwlr_layer_surface_v1#{m[1]}",
                    "surface": f"wl_surface#{surface}",
                    "viewport": f"wp_viewport#{viewports.get(surface)}",
                    "buffer": None,
                    "output": names.get(m[2]),
                    "line": i,
                }
            )
        elif (m := PIXEL_BUFFER.search(line)) and made and made[-1]["buffer"] is None:
            # The driver creates the buffer right after the role.
            made[-1]["buffer"] = f"wl_buffer#{m[1]}"
    return made


def destroy_problems(lines, solid):
    """Why `solid`, one of objects(lines), was not destroyed as the driver closes it: each of
    its viewport, buffer, role and wl_surface destroyed exactly once, the viewport and the
    buffer before the role, the role before the wl_surface, and no request on any of them
    after its destroy. A list, empty when it was."""
    found, at = [], {}
    for key in ("viewport", "buffer", "layer", "surface"):
        name = solid[key]
        hits = [
            i
            for i, line in enumerate(lines)
            if i > solid["line"] and f"-> {name}.destroy()" in line
        ]
        if len(hits) != 1:
            found.append(f"{solid['output']}: {name} destroyed {len(hits)} times")
            continue
        at[key] = hits[0]
        if any(f"-> {name}." in line for line in lines[hits[0] + 1 :]):
            found.append(f"{solid['output']}: a request on {name} after its destroy")
    if len(at) == 4 and not (max(at["viewport"], at["buffer"]) < at["layer"] < at["surface"]):
        found.append(f"{solid['output']}: destroyed out of order, at lines {at}")
    return found


def closed_lines(printed):
    """The surfaces the client printed as reported closed through Application::closed."""
    return [line for line in printed.read_text().splitlines() if line.startswith("closed ")]


def wait_shown(tag, trace, outputs, client):
    """Waits until the trace shows one solid surface per output of `outputs`, then checks that
    they stay so for a second and that the client still runs."""
    try:
        until(
            f"{tag}: the solid surfaces are not shown",
            lambda: not problems(trace.read_text().splitlines(), outputs),
        )
    except SystemExit:
        print("\n".join(problems(trace.read_text().splitlines(), outputs)), file=sys.stderr)
        raise
    time.sleep(1)
    if found := problems(trace.read_text().splitlines(), outputs):
        raise SystemExit(f"toolkit_solid_check: {tag}: {found}")
    if client.poll() is not None:
        raise SystemExit(f"toolkit_solid_check: {tag}: the client exited; see {trace}")


def wait_destroyed(tag, trace, solids):
    """Waits until each of `solids` was destroyed as destroy_problems wants, then checks that
    nothing more was sent on them for a second."""

    def found():
        lines = trace.read_text().splitlines()
        return [p for solid in solids for p in destroy_problems(lines, solid)]

    try:
        until(f"{tag}: the solid surfaces were not destroyed", lambda: not found())
    except SystemExit:
        print("\n".join(found()), file=sys.stderr)
        raise
    time.sleep(1)
    if problem := found():
        raise SystemExit(f"toolkit_solid_check: {tag}: {problem}")


def start_client(display, env, trace, printed):
    """The client on `display`, its trace in `trace`, what it prints in `printed`, its input a
    pipe: a line closes its surfaces."""
    with open(trace, "w") as err, open(printed, "w") as out:
        return subprocess.Popen(
            [CLIENT],
            env=dict(env, WAYLAND_DISPLAY=display, WAYLAND_DEBUG="1"),
            stdin=subprocess.PIPE,
            stdout=out,
            stderr=err,
            text=True,
        )


def stop(*processes):
    for process in processes:
        if process is not None:
            process.kill()
            process.wait()


def run(tag, sizes):
    """The client under athanor-sulphur on outputs of `sizes`, [(w, h)], until its surfaces are
    shown, then closed with Shell::close at a line on its input: its peak resident memory while
    they were shown, in KiB."""
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    runtime.mkdir(mode=0o700, parents=True, exist_ok=True)
    log = Path(f"/out/toolkit-solid-{tag}-compositor.log")
    trace = Path(f"/out/toolkit-solid-{tag}.trace")
    printed = Path(f"/out/toolkit-solid-{tag}.stdout")
    arguments = [a for w, h in sizes for a in ("--output", f"{w}x{h}")]
    with open(log, "w") as out:
        compositor = subprocess.Popen(
            [COMPOSITOR, "--headless", *arguments],
            env=dict(os.environ, RUST_LOG="info"),
            stdout=out,
            stderr=out,
        )
    client = None
    try:
        until("athanor-sulphur never listened", lambda: LISTENING.search(log.read_text()))
        display = LISTENING.search(log.read_text())[1]
        client = start_client(display, os.environ, trace, printed)
        outputs = {f"headless-{i}": size for i, size in enumerate(sizes)}
        wait_shown(tag, trace, outputs, client)
        peak = peak_kib(client.pid)
        client.stdin.write("close\n")
        client.stdin.flush()
        wait_destroyed(f"{tag}, closed", trace, objects(trace.read_text().splitlines()))
        if reported := closed_lines(printed):
            raise SystemExit(f"toolkit_solid_check: {tag}: Shell::close reported {reported}")
        if client.poll() is not None:
            raise SystemExit(f"toolkit_solid_check: {tag}: the client exited; see {trace}")
        return peak
    finally:
        stop(client, compositor)


def unplugged():
    """Under sway's headless backend, which removes outputs as athanor-sulphur's cannot yet (C1
    task 8): of two outputs, the one unplugged takes its solid surface with it, reported closed
    once through Application::closed and destroyed as at a close, and the other keeps its own."""
    runtime = Path(os.environ["XDG_RUNTIME_DIR"]) / "sway"
    runtime.mkdir(mode=0o700, parents=True, exist_ok=True)
    env = dict(
        os.environ,
        XDG_RUNTIME_DIR=str(runtime),
        WLR_BACKENDS="headless",
        WLR_RENDERER="pixman",
        WLR_LIBINPUT_NO_DEVICES="1",
    )
    config = runtime / "sway.conf"
    config.write_text("output HEADLESS-1 mode 1280x800\n")
    trace = Path("/out/toolkit-solid-unplug.trace")
    printed = Path("/out/toolkit-solid-unplug.stdout")
    with open("/out/toolkit-solid-sway.log", "w") as log:
        compositor = subprocess.Popen(["sway", "-c", str(config)], env=env, stdout=log, stderr=log)
    client = None
    try:
        until("sway did not start", lambda: list(runtime.glob("sway-ipc.*.sock")))
        os.environ["SWAYSOCK"] = str(next(runtime.glob("sway-ipc.*.sock")))
        until("sway offers no Wayland socket", lambda: list(runtime.glob("wayland-[0-9]")))
        sway("create_output")
        client = start_client(next(runtime.glob("wayland-[0-9]")).name, env, trace, printed)
        outputs = {
            o["name"]: (o["rect"]["width"], o["rect"]["height"])
            for o in json.loads(sway("-r", "-t", "get_outputs"))
        }
        if sorted(outputs) != ["HEADLESS-1", "HEADLESS-2"]:
            raise SystemExit(f"toolkit_solid_check: sway's outputs are {sorted(outputs)}")
        wait_shown("unplug", trace, outputs, client)
        sway("output", "HEADLESS-2", "unplug")
        gone = [s for s in objects(trace.read_text().splitlines()) if s["output"] == "HEADLESS-2"]
        wait_destroyed("unplug", trace, gone)
        if len(reported := closed_lines(printed)) != 1:
            raise SystemExit(f"toolkit_solid_check: unplug: reported closed {reported}, not once")
        kept = {"HEADLESS-1": outputs["HEADLESS-1"]}
        if found := problems(trace.read_text().splitlines(), kept):
            raise SystemExit(f"toolkit_solid_check: unplug: {found}")
    finally:
        stop(client, compositor)


def main():
    small = run("small", [(1280, 800)])
    large = run("large", [(3840, 2160), (3840, 2160)])
    print(
        f"toolkit_solid_check: peak resident memory {small} KiB on one 1280x800 output, "
        f"{large} KiB on two 3840x2160 outputs"
    )
    if large - small > GROWTH_KIB:
        raise SystemExit(f"toolkit_solid_check: it grew by {large - small} KiB, over {GROWTH_KIB}")
    unplugged()
    print("toolkit_solid_check: closed by Shell::close and by an unplugged output, in order")


if __name__ == "__main__":
    main()
