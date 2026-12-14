"""x11_handshake.py: run in the guest's session (`DISPLAY=:N python3 -B x11_handshake.py`) by
default-session-acceptance.sh, to prove that an X11 client completes the connection setup through
DISPLAY. The image ships no X client to do it (doc_session.md item 10).

Connects to the local socket of DISPLAY as Xlib does, abstract first and then
/tmp/.X11-unix/XN, sends the connection setup with the MIT-MAGIC-COOKIE-1 of $XAUTHORITY when the
session sets one and the file holds a cookie for the display, otherwise with no authorization,
and prints the server's vendor and protocol version. Exits 1 with the server's reason, or the
socket error, when the setup does not succeed.
"""

import os
import socket
import struct
import sys

COOKIE = b"MIT-MAGIC-COOKIE-1"
FAMILY_LOCAL = 256
FAMILY_WILD = 65535
STATUS = {0: "Failed", 1: "Success", 2: "Authenticate"}


def display_number(display):
    """The display number of a local DISPLAY, ":N", ":N.S" or "unix:N"."""
    host, sep, rest = display.rpartition(":")
    if not sep or host not in ("", "unix"):
        raise ValueError(f"DISPLAY {display!r} is not a local display")
    number = rest.partition(".")[0]
    if not number.isdigit():
        raise ValueError(f"DISPLAY {display!r} has no display number")
    return number


def xauth_entries(data):
    """(family, address, number, name, data) of each entry of an Xauthority file."""
    entries, at = [], 0
    while at < len(data):
        (family,) = struct.unpack_from(">H", data, at)
        at += 2
        fields = []
        for _ in range(4):
            (length,) = struct.unpack_from(">H", data, at)
            at += 2
            if at + length > len(data):
                raise ValueError("the Xauthority file is truncated")
            fields.append(data[at : at + length])
            at += length
        entries.append((family, *fields))
    return entries


def cookie_for(entries, number, hostname):
    """The MIT-MAGIC-COOKIE-1 of the first entry for local display `number`, as Xlib picks it."""
    for family, address, entry_number, name, data in entries:
        if name != COOKIE or entry_number not in (b"", number.encode()):
            continue
        if family == FAMILY_WILD or (
            family == FAMILY_LOCAL and address == hostname.encode()
        ):
            return data
    return None


def pad(data):
    return data + b"\0" * (-len(data) % 4)


def setup_request(cookie):
    name, data = (COOKIE, cookie) if cookie else (b"", b"")
    head = struct.pack("<BxHHHHxx", ord("l"), 11, 0, len(name), len(data))
    return head + pad(name) + pad(data)


def parse_reply(head, rest):
    """(status, protocol "major.minor", vendor or the server's reason)."""
    status, reason_length, major, minor, _ = struct.unpack("<BBHHH", head)
    if status == 1:
        (vendor_length,) = struct.unpack_from("<H", rest, 16)
        text = rest[32 : 32 + vendor_length]
    elif status == 0:
        text = rest[:reason_length]
    else:
        text = rest.rstrip(b"\0")
    return status, f"{major}.{minor}", text.decode("latin-1")


def recv_exactly(sock, size):
    data = b""
    while len(data) < size:
        chunk = sock.recv(size - len(data))
        if not chunk:
            raise ConnectionError(
                f"the server closed the connection after {len(data)} of {size} bytes"
            )
        data += chunk
    return data


def connect(number):
    path = f"/tmp/.X11-unix/X{number}"
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        sock.connect("\0" + path)
    except OSError:
        sock.close()
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.connect(path)
    return sock


def main():
    display = os.environ.get("DISPLAY", "")
    try:
        number = display_number(display)
        cookie = None
        authority = os.environ.get("XAUTHORITY")
        if authority and os.path.exists(authority):
            with open(authority, "rb") as file:
                cookie = cookie_for(
                    xauth_entries(file.read()), number, socket.gethostname()
                )
        with connect(number) as sock:
            sock.settimeout(10)
            sock.sendall(setup_request(cookie))
            head = recv_exactly(sock, 8)
            (extra,) = struct.unpack_from("<H", head, 6)
            status, protocol, text = parse_reply(head, recv_exactly(sock, extra * 4))
    except (OSError, ValueError) as error:
        print(f"x11_handshake.py: {display}: {error}", file=sys.stderr)
        return 1
    auth = "MIT-MAGIC-COOKIE-1" if cookie else "no authorization"
    if status != 1:
        print(
            f"x11_handshake.py: {display}: {STATUS.get(status, status)} ({auth}): {text}",
            file=sys.stderr,
        )
        return 1
    print(f"{display}: X{protocol}, vendor {text!r}, {auth}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
