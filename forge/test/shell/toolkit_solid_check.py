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
number of outputs.
"""

import os
import re
import subprocess
import sys
import time
from pathlib import Path

from toolkit_layer_check import GET, OUTPUT_NAME, WL_SURFACE, live_surfaces, until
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


def run(tag, sizes):
    """The client under athanor-sulphur on outputs of `sizes`, [(w, h)], until its surfaces are
    shown: its peak resident memory, in KiB."""
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    runtime.mkdir(mode=0o700, parents=True, exist_ok=True)
    log = Path(f"/out/toolkit-solid-{tag}-compositor.log")
    trace = Path(f"/out/toolkit-solid-{tag}.trace")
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
        until(
            "athanor-sulphur never listened", lambda: LISTENING.search(log.read_text())
        )
        display = LISTENING.search(log.read_text())[1]
        with open(trace, "w") as out:
            client = subprocess.Popen(
                [CLIENT],
                env=dict(os.environ, WAYLAND_DISPLAY=display, WAYLAND_DEBUG="1"),
                stdout=out,
                stderr=out,
            )
        outputs = {f"headless-{i}": size for i, size in enumerate(sizes)}
        try:
            until(
                f"{tag}: the solid surfaces are not shown",
                lambda: not problems(trace.read_text().splitlines(), outputs),
            )
        except SystemExit:
            print(
                "\n".join(problems(trace.read_text().splitlines(), outputs)),
                file=sys.stderr,
            )
            raise
        # Shown: settle, then check that they stay so, and that the client still runs.
        time.sleep(1)
        if found := problems(trace.read_text().splitlines(), outputs):
            raise SystemExit(f"toolkit_solid_check: {tag}: {found}")
        if client.poll() is not None:
            raise SystemExit(
                f"toolkit_solid_check: {tag}: the client exited; see {trace}"
            )
        return peak_kib(client.pid)
    finally:
        for process in (client, compositor):
            if process is not None:
                process.kill()
                process.wait()


def main():
    small = run("small", [(1280, 800)])
    large = run("large", [(3840, 2160), (3840, 2160)])
    print(
        f"toolkit_solid_check: peak resident memory {small} KiB on one 1280x800 output, "
        f"{large} KiB on two 3840x2160 outputs"
    )
    if large - small > GROWTH_KIB:
        raise SystemExit(
            f"toolkit_solid_check: it grew by {large - small} KiB, over {GROWTH_KIB}"
        )


if __name__ == "__main__":
    main()
