"""A full-screen window of one sentinel colour, for the lock stage of the ISO acceptance
(doc_lock_and_prompts.md LP18 step 3, criterion 13 of #1592).

console.py starts it in the desktop session before the lock and keeps two screendumps: one
before the lock, which must hold the colour, and one while locked, which must hold none of it.
The guest has no checkout and may have no Wayland binding for Python, so this is a client of
the bare protocol over the compositor's socket: wl_compositor, wl_shm and xdg_wm_base, one
xdg_toplevel set full-screen and one shared-memory buffer of SENTINEL. It runs until the
compositor closes the connection or its unit is stopped, and exits 1 on a protocol error.
"""

import array
import mmap
import os
import socket
import struct
import sys

# The sentinel, as the screendump's RGB bytes show it; the buffer is XRGB8888, B G R X in memory.
SENTINEL = (0x12, 0xEB, 0x5A)
XRGB8888 = 1
# The size drawn when the compositor leaves it to the client (a configure of 0 by 0).
FALLBACK = (1280, 800)


def u32(*values):
    return struct.pack(f"<{len(values)}I", *values)


def string(text):
    data = text.encode() + b"\0"
    return u32(len(data)) + data + b"\0" * (-len(data) % 4)


class Connection:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.next_id = 2
        self.pending = b""

    def new_id(self):
        self.next_id += 1
        return self.next_id - 1

    def send(self, obj, opcode, payload=b"", fd=None):
        message = u32(obj, ((8 + len(payload)) << 16) | opcode) + payload
        if fd is None:
            self.sock.sendall(message)
        else:
            self.sock.sendmsg(
                [message],
                [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [fd]))],
            )

    def events(self):
        """Yields (object, opcode, payload) until the compositor closes the connection."""
        while True:
            while len(self.pending) >= 8:
                obj, word = struct.unpack_from("<II", self.pending)
                size = word >> 16
                if size < 8 or len(self.pending) < size:
                    break
                yield obj, word & 0xFFFF, self.pending[8:size]
                self.pending = self.pending[size:]
            data = self.sock.recv(65536)
            if not data:
                return
            self.pending += data


def buffer_fd(width, height):
    """A memfd of width by height XRGB8888 pixels, every one the sentinel."""
    red, green, blue = SENTINEL
    fd = os.memfd_create("sentinel")
    size = width * height * 4
    os.ftruncate(fd, size)
    with mmap.mmap(fd, size) as pixels:
        pixels.write(bytes((blue, green, red, 0xFF)) * (width * height))
    return fd, size


def main():
    path = os.path.join(
        os.environ["XDG_RUNTIME_DIR"], os.environ.get("WAYLAND_DISPLAY", "wayland-0")
    )
    wl = Connection(path)
    registry = wl.new_id()
    wl.send(1, 1, u32(registry))  # wl_display.get_registry
    synced = wl.new_id()
    wl.send(1, 0, u32(synced))  # wl_display.sync
    bound = {}
    wants = {"wl_compositor": 4, "wl_shm": 1, "xdg_wm_base": 1}
    surface = xdg_surface = toplevel = None
    size = (0, 0)
    drawn = None
    for obj, opcode, payload in wl.events():
        if obj == 1 and opcode == 0:  # wl_display.error
            print(f"sentinel: protocol error {payload!r}", file=sys.stderr)
            return 1
        if obj == registry and opcode == 0:  # wl_registry.global
            name, length = struct.unpack_from("<II", payload)
            interface = payload[8 : 8 + length - 1].decode()
            version = struct.unpack_from("<I", payload, 8 + length + (-length % 4))[0]
            if interface in wants:
                bound[interface] = wl.new_id()
                wl.send(
                    registry,
                    0,
                    u32(name)
                    + string(interface)
                    + u32(min(version, wants[interface]), bound[interface]),
                )
        elif obj == synced and opcode == 0:  # wl_callback.done: every global is known
            missing = sorted(set(wants) - set(bound))
            if missing:
                print(
                    f"sentinel: the compositor offers no {', '.join(missing)}",
                    file=sys.stderr,
                )
                return 1
            surface = wl.new_id()
            wl.send(bound["wl_compositor"], 0, u32(surface))  # create_surface
            xdg_surface = wl.new_id()
            wl.send(
                bound["xdg_wm_base"], 2, u32(xdg_surface, surface)
            )  # get_xdg_surface
            toplevel = wl.new_id()
            wl.send(xdg_surface, 1, u32(toplevel))  # get_toplevel
            wl.send(toplevel, 2, string("Athanor sentinel"))  # set_title
            wl.send(
                toplevel, 11, u32(0)
            )  # set_fullscreen on the compositor's choice of output
            wl.send(surface, 6)  # commit, which asks for the first configure
        elif obj == bound.get("xdg_wm_base") and opcode == 0:  # ping
            wl.send(obj, 3, payload[:4])  # pong
        elif obj == toplevel and opcode == 0:  # xdg_toplevel.configure
            size = struct.unpack_from("<ii", payload)
        elif obj == toplevel and opcode == 1:  # xdg_toplevel.close
            return 0
        elif obj == xdg_surface and opcode == 0:  # xdg_surface.configure
            wl.send(xdg_surface, 4, payload[:4])  # ack_configure
            width, height = size if size[0] > 0 and size[1] > 0 else FALLBACK
            if drawn != (width, height):
                fd, length = buffer_fd(width, height)
                pool = wl.new_id()
                wl.send(
                    bound["wl_shm"], 0, u32(pool) + u32(length), fd=fd
                )  # create_pool
                os.close(fd)
                buffer = wl.new_id()
                wl.send(
                    pool, 0, u32(buffer, 0, width, height, width * 4, XRGB8888)
                )  # create_buffer
                wl.send(pool, 1)  # destroy: the buffer keeps the memory
                wl.send(surface, 1, u32(buffer, 0, 0))  # attach
                wl.send(surface, 9, u32(0, 0, width, height))  # damage_buffer
                drawn = (width, height)
            wl.send(surface, 6)  # commit
    return 0


if __name__ == "__main__":
    sys.exit(main())
