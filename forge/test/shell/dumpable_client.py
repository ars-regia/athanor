"""dumpable_client.py <before|after> - a Wayland client that turns non-dumpable before or after
it connects, and prints, as one JSON line, the globals it is offered then and its dumpable flag
(doc_lock_and_prompts.md D42, #1400). compositor_e2e.py runs it under athanor-sulphur as the
session lock's allow-list line names: a copy of this interpreter at /usr/bin/athanor-lock, run by
in-unit.sh in athanor-lock.service.

`after` does what athanor-lock does through Sal: it connects, waits for a roundtrip, which
Sulphur answers only once it has accepted, identified and admitted the client, then sets
PR_SET_DUMPABLE 0 as Sal's Application::start does, and only then asks for a registry, so the
globals it prints are offered to a process that is no longer dumpable. `before` sets the flag
before it connects, when Sulphur cannot yet have read /proc/<pid>/exe.

Raw wire protocol, as lock_e2e.py's type_keys: the rig has no Wayland binding for Python. The
flag is set in this process, since an exec resets it.
"""

import ctypes
import json
import os
import socket
import struct
import sys

PR_GET_DUMPABLE, PR_SET_DUMPABLE = 3, 4
libc = ctypes.CDLL(None, use_errno=True)


def undump():
    if libc.prctl(PR_SET_DUMPABLE, 0, 0, 0, 0) != 0:
        sys.exit(f"PR_SET_DUMPABLE 0: {os.strerror(ctypes.get_errno())}")


def message(obj, opcode, payload):
    """One request in Wayland's wire format."""
    return struct.pack("=II", obj, (8 + len(payload)) << 16 | opcode) + payload


def until_done(wire, callback, registry=None):
    """Reads events until wl_callback `callback` is done; returns the interfaces `registry`
    announced, and exits on wl_display's error or a closed connection."""
    found, data = [], b""
    while True:
        while len(data) < 8 or len(data) < struct.unpack_from("=I", data, 4)[0] >> 16:
            chunk = wire.recv(4096)
            if not chunk:
                sys.exit("the compositor closed the connection")
            data += chunk
        obj, word = struct.unpack_from("=II", data)
        body, data = data[8 : word >> 16], data[word >> 16 :]
        if obj == 1 and word & 0xFFFF == 0:
            sys.exit(f"the compositor sent wl_display.error: {body!r}")
        if obj == registry and word & 0xFFFF == 0:
            (length,) = struct.unpack_from("=I", body, 4)
            found.append(body[8 : 8 + length - 1].decode())
        if obj == callback and word & 0xFFFF == 0:
            return found


if sys.argv[1:] not in (["before"], ["after"]):
    sys.exit(__doc__)
mode = sys.argv[1]
if mode == "before":
    undump()
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as wire:
    wire.connect(
        os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"])
    )
    # wl_display.sync as 2.
    wire.sendall(message(1, 0, struct.pack("=I", 2)))
    until_done(wire, 2)
    if mode == "after":
        undump()
    # get_registry as 3, then sync as 4.
    wire.sendall(
        message(1, 1, struct.pack("=I", 3)) + message(1, 0, struct.pack("=I", 4))
    )
    offered = until_done(wire, 4, registry=3)
print(
    json.dumps(
        {
            "executable": os.readlink("/proc/self/exe"),
            "dumpable": libc.prctl(PR_GET_DUMPABLE, 0, 0, 0, 0),
            "globals": offered,
        }
    ),
    flush=True,
)
