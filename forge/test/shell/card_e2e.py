#!/usr/bin/python3
"""card_e2e.py <greeter|lock> - the password card follows the pointer between two outputs
(doc_lock_and_prompts.md LP6 and D44, #2175). Run by `rig.sh card-e2e`.

- greeter: RIG_HOLD of a scene of athanor-greeter-ui under athanor-sulphur on two headless
  outputs, with a fake greetd that records the password and refuses it.
- lock: athanor-lock under sway on two headless outputs, with lock_e2e.py's fake logind and fake
  athanor-unlockd. Not under athanor-sulphur: it delivers no virtual key or motion while the
  session is locked, and its headless backend has no physical device. Its own part, the pointer
  that enters the other output's lock surface and the keyboard that stays, is in its fixture
  (`a_pen_takes_the_pointer_to_another_lock_surface_and_a_touch_does_not`).

For both: with the pointer on the second output, that output shows the card and the first shows
what the second showed; a password typed there without a click arrives whole; and one typed half
before and half after the pointer goes to the other output arrives whole too, with the card where
it was. A picture without the card holds no caret, so two of them are the same bytes.
"""

import json
import re
import os
import socket
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

IN_UNIT = "/repo/forge/test/shell/in-unit.sh"
GREETD = Path("/tmp/greetd.sock")
TIMEOUT = 15
# The compositor's `locked` and the lock's `unlock_and_destroy` in its WAYLAND_DEBUG trace, whose
# objects are named interface#id or interface@id by the version of libwayland.
LOCKED = re.compile(r"(?<!-> )ext_session_lock_v1[#@]\d+\.locked\(")
UNLOCKED = re.compile(r"-> ext_session_lock_v1[#@]\d+\.unlock_and_destroy\(")
# The points in the middle of each output, for athanor-sal-pointer's extent over both.
MIDDLE = ((320, 400), (960, 400))


def fail(text):
    raise SystemExit(f"card_e2e: {text}")


def until(what, done):
    deadline = time.monotonic() + TIMEOUT
    while time.monotonic() < deadline:
        if done():
            return
        time.sleep(0.2)
    fail(what)


class Desk:
    """The pointer, the keyboard and the pictures of the two outputs. Under athanor-sulphur each
    tool runs as the unit its allow-list grants."""

    def __init__(self, tag, outputs, units):
        self.tag, self.outputs, self.units, self.shots = tag, outputs, units, 0
        self.pointer = subprocess.Popen(
            self.tool("rig-pointer.service", "/out/bin/athanor-sal-pointer"),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
        )

    def tool(self, unit, *command):
        return [IN_UNIT, unit, *command] if self.units else list(command)

    def point(self, output):
        x, y = MIDDLE[output]
        self.pointer.stdin.write(f"move {x} {y}\n")
        self.pointer.stdin.flush()
        if self.pointer.stdout.readline().strip() != "ok":
            fail(f"the pointer did not go to output {output}")
        time.sleep(0.5)

    def type(self, text, enter=False):
        """wtype's keyboard exists only while it runs: it waits before its first key."""
        keys = ["-s", "500", text, *(["-k", "Return"] if enter else [])]
        subprocess.run(
            self.tool("rig-wtype.service", "/usr/bin/wtype", *keys),
            check=True,
            timeout=TIMEOUT,
        )
        time.sleep(0.5)

    def picture(self, output):
        """The picture of `output` below the date, where the card is: the clock above it moves on,
        as scene.sh's clock starts at a time and runs."""
        path = Path(f"/out/{self.tag}-{self.shots}-{output}.png")
        subprocess.run(
            self.tool(
                "rig-grim.service",
                "/usr/bin/grim",
                "-o",
                self.outputs[output],
                str(path),
            ),
            check=True,
            timeout=TIMEOUT,
        )
        return subprocess.run(
            # -strip: no date of its own in the PNG, so equal pictures are equal bytes.
            [
                "magick",
                str(path),
                "-crop",
                "1280x600+0+200",
                "+repage",
                "-strip",
                "png:-",
            ],
            check=True,
            capture_output=True,
            timeout=TIMEOUT,
        ).stdout

    def card_on(self, output, step):
        """Fails unless `output` alone shows the card. Below the date, a picture with the card
        holds more than one without it, the background alone, whose PNG is a fifth smaller; and
        every picture without the card is the same bytes, `self.plain`, the first one taken."""
        self.shots += 1
        card, plain = self.picture(output), self.picture(1 - output)
        self.plain = getattr(self, "plain", plain)
        if plain != self.plain or len(card) * 0.8 < len(plain):
            fail(
                f"{step}: the card is not on output {output} alone; see /out/{self.tag}-*.png"
            )
        print(f"{step}: the card on output {output} alone", flush=True)


class Greetd:
    """A greetd that asks for a password, keeps the answer and refuses it."""

    def __init__(self):
        GREETD.unlink(missing_ok=True)
        self.passwords = []
        self.server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.server.bind(str(GREETD))
        GREETD.chmod(0o666)
        self.server.listen()
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            client, _ = self.server.accept()
            with client, client.makefile("rwb", buffering=0) as stream:
                while header := stream.read(4):
                    request = json.loads(stream.read(struct.unpack("=I", header)[0]))
                    answer = {"type": "success"}
                    if request["type"] == "create_session":
                        answer = {
                            "type": "auth_message",
                            "auth_message_type": "secret",
                            "auth_message": "Password:",
                        }
                    elif request["type"] == "post_auth_message_response":
                        self.passwords.append(request["response"])
                        answer = {
                            "type": "error",
                            "error_type": "auth_error",
                            "description": "refused",
                        }
                    data = json.dumps(answer).encode()
                    stream.write(struct.pack("=I", len(data)) + data)


def greeter():
    greetd = Greetd()
    desk = Desk("card-e2e-greeter", ["headless-0", "headless-1"], units=True)

    def arrived(password):
        until(
            f"greetd did not receive {password!r}: {greetd.passwords}",
            lambda: greetd.passwords[-1:] == [password],
        )
        print(f"{password!r} arrived whole", flush=True)
        # The refusal shows, and the field takes input again.
        time.sleep(2)

    desk.card_on(0, "at start")
    desk.point(1)
    desk.card_on(1, "the pointer on the second output")
    desk.type("no-click", enter=True)
    arrived("no-click")
    desk.point(0)
    desk.card_on(0, "the pointer back on the first output")
    desk.type("half-")
    desk.point(1)
    desk.card_on(0, "the pointer away in the middle of a password")
    desk.type("and-half", enter=True)
    arrived("half-and-half")


def count(pattern, trace):
    return sum(
        bool(pattern.search(line))
        for line in trace.read_text(errors="replace").splitlines()
    )


def lock():
    import lock_e2e

    tag = "card-e2e-lock"
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    runtime.mkdir(mode=0o700, parents=True, exist_ok=True)
    Path("/run/dbus").mkdir(parents=True, exist_ok=True)
    bus = Path("/tmp/card-bus.conf")
    bus.write_text(
        "<busconfig><include>/usr/share/dbus-1/session.conf</include></busconfig>"
    )
    subprocess.Popen(
        [
            "dbus-daemon",
            f"--config-file={bus}",
            "--nofork",
            f"--address=unix:path={lock_e2e.SYSTEM_BUS}",
        ]
    )
    until("no system bus", Path(lock_e2e.SYSTEM_BUS).exists)
    config = runtime / "sway.conf"
    config.write_text("output * mode 1280x800\n")
    with open(f"/out/{tag}-sway.log", "w") as log:
        subprocess.Popen(
            ["sway", "-c", str(config)],
            env=dict(
                os.environ,
                WLR_BACKENDS="headless",
                WLR_HEADLESS_OUTPUTS="2",
                WLR_RENDERER="pixman",
                WLR_LIBINPUT_NO_DEVICES="1",
            ),
            stdout=log,
            stderr=log,
        )
    until("sway offers no Wayland socket", lambda: list(runtime.glob("wayland-[0-9]")))
    os.environ["WAYLAND_DISPLAY"] = next(runtime.glob("wayland-[0-9]")).name
    until("sway offers no IPC socket", lambda: list(runtime.glob("sway-ipc.*.sock")))
    os.environ["SWAYSOCK"] = str(next(runtime.glob("sway-ipc.*.sock")))
    logind, helper = lock_e2e.Logind(), lock_e2e.Helper()
    trace = Path(f"/out/{tag}.trace")
    with open(trace, "w") as out:
        subprocess.Popen(
            ["/out/bin/athanor-lock"],
            env=dict(os.environ, WAYLAND_DEBUG="1"),
            stderr=out,
        )
    until("the lock did not start", lambda: logind.called("Inhibit"))
    # Sway places its outputs left to right in an order of its own.
    shown = json.loads(
        subprocess.run(
            ["swaymsg", "-r", "-t", "get_outputs"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
    )
    names = [o["name"] for o in sorted(shown, key=lambda o: o["rect"]["x"])]
    desk = Desk(tag, names, units=False)

    def locked(cycle):
        vars(desk).pop("plain", None)
        logind.lock()
        until("not locked", lambda: count(LOCKED, trace) == cycle)
        time.sleep(2)

    def unlocked(cycle):
        until(
            f"the password did not unlock: {helper.verdicts}",
            lambda: (
                helper.verdicts == ["SUCCESS"] * cycle
                and count(UNLOCKED, trace) == cycle
            ),
        )
        print("the password arrived whole", flush=True)

    whole = lock_e2e.PASSWORD
    # Sway tells a lock surface of the pointer when it moves, not when the surface appears: the
    # card of a lock asked for with the pointer resting on the second output is the lock's unit
    # test's (`the_card_is_where_the_pointer_rests_when_the_lock_is_asked_for`).
    for cycle in (1, 2):
        desk.point(0)
        locked(cycle)
        desk.card_on(0, "locked with the pointer on the first output")
        desk.point(1)
        desk.card_on(1, "the pointer on the second output")
        if cycle == 1:
            desk.type(whole, enter=True)
            unlocked(1)
    desk.type(whole[:3])
    desk.point(0)
    desk.card_on(1, "the pointer away in the middle of a password")
    desk.type(whole[3:], enter=True)
    unlocked(2)


if __name__ == "__main__":
    {"greeter": greeter, "lock": lock}[sys.argv[1]]()
