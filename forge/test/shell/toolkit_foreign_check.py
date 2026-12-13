#!/usr/bin/python3
"""toolkit_foreign_check.py - athanor-sal's xdg-foreign (doc_settings.md section 7, SL9): a
window exported for another client, and a dialog over another client's window, under
athanor-sulphur on its headless backend.

Runs inside the rig. Starts athanor-sulphur, then `athanor-sal-foreign` twice, as two clients:
A opens a window, which holds the keyboard, and exports it; B opens dialogs over A's handle.
athanor-sulphur gives the keyboard to a new toplevel of another client only when its parent's
client holds the keyboard (its fixture, src/fixture/parented.rs), so B's dialog taking the
keyboard shows that it is A's child, and a dialog on a handle no window exported, which must not
take it, is the negative control. Then A closes its window: B's dialog is told its parent ended,
and stays open. B runs with WAYLAND_DEBUG, whose trace shows the parent set and the dialog made
modal. Last, a handle of 257 bytes is refused, and B keeps running. Prints one PASS line per case.
"""

import os
import queue
import re
import subprocess
import threading
import time
from pathlib import Path

COMPOSITOR = "/out/bin/athanor-sulphur"
CLIENT = "/out/bin/athanor-sal-foreign"
LISTENING = re.compile(r"listening.*\"(wayland-\d+)\"")
# How long a line the client must print may take, and how long one it must not print is waited for.
WAIT = 10.0
QUIET = 5.0
SET_PARENT = re.compile(r"-> zxdg_imported_v2#\d+\.set_parent_of\(")
SET_MODAL = re.compile(r"-> xdg_dialog_v1#\d+\.set_modal\(")


class Client:
    """athanor-sal-foreign on `display`, its lines read as it prints them."""

    def __init__(self, name, display, trace=None):
        self.name = name
        env = dict(os.environ, WAYLAND_DISPLAY=display)
        if trace is not None:
            env["WAYLAND_DEBUG"] = "1"
        self.err = open(trace or f"/out/toolkit-foreign-{name}.stderr", "w")
        self.process = subprocess.Popen(
            [CLIENT],
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.err,
            text=True,
        )
        if self.process.stdin is None or self.process.stdout is None:
            raise SystemExit(f"FAIL start: {name} has no pipes")
        self.stdin, self.stdout = self.process.stdin, self.process.stdout
        self.lines = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.stdout:
            self.lines.put(line.strip())

    def send(self, line):
        self.stdin.write(line + "\n")
        self.stdin.flush()

    def expect(self, wanted, case, wait=WAIT, refused=("error",)):
        """The first line that starts with `wanted`, within `wait` seconds, the lines before it
        skipped; fails the case without one, or at a line before it that starts with one of
        `refused`."""
        end = time.monotonic() + wait
        while (left := end - time.monotonic()) > 0:
            try:
                line = self.lines.get(timeout=left)
            except queue.Empty:
                break
            if line.startswith(wanted):
                return line
            if line.startswith(refused):
                raise SystemExit(f"FAIL {case}: {self.name} printed {line!r}")
        raise SystemExit(
            f"FAIL {case}: {self.name} printed no {wanted!r} within {wait} s"
        )

    def quiet(self, unwanted, case):
        """Fails the case if a line that starts with `unwanted` comes within QUIET seconds."""
        end = time.monotonic() + QUIET
        while (left := end - time.monotonic()) > 0:
            try:
                line = self.lines.get(timeout=left)
            except queue.Empty:
                return
            if line.startswith(unwanted):
                raise SystemExit(f"FAIL {case}: {self.name} printed {line!r}")

    def stop(self):
        if self.process.poll() is None:
            self.process.kill()
        self.process.wait()
        self.err.close()


def main():
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    runtime.mkdir(mode=0o700, parents=True, exist_ok=True)
    log = Path("/out/toolkit-foreign-compositor.log")
    trace = Path("/out/toolkit-foreign-b.trace")
    with open(log, "w") as out:
        compositor = subprocess.Popen(
            [COMPOSITOR, "--headless", "--output", "1280x800"],
            env=dict(os.environ, RUST_LOG="info"),
            stdout=out,
            stderr=out,
        )
    a = b = None
    try:
        end = time.monotonic() + WAIT
        while (listening := LISTENING.search(log.read_text())) is None:
            if time.monotonic() > end or compositor.poll() is not None:
                raise SystemExit(
                    f"FAIL start: athanor-sulphur never listened; see {log}"
                )
            time.sleep(0.1)
        display = listening[1]

        a = Client("a", display)
        a.send("window")
        a.expect("drawn", "export")
        a.expect("keyboard", "export")
        a.send("export")
        # The handle comes within 5 s of the request (criterion 3).
        handle = a.expect("handle ", "export", wait=QUIET).split(" ", 1)[1]
        if not handle:
            raise SystemExit("FAIL export: an empty handle")
        print(f"PASS export: A's window exported as a handle of {len(handle)} bytes")

        b = Client("b", display, trace)
        b.send("dialog " + "0" * 32)
        # A keyboard before the dialog is drawn fails the case as one after it does.
        b.expect("drawn", "negative control", refused=("error", "keyboard"))
        b.quiet("keyboard", "negative control")
        b.send("close")
        b.expect("closed", "negative control")
        print(
            "PASS negative control: a dialog on a handle no window exported has no keyboard"
        )

        b.send(f"modal {handle}")
        b.expect("drawn", "import")
        b.expect("keyboard", "import")
        print(
            "PASS import: B's dialog on A's handle takes the keyboard A held, as A's child"
        )

        text = trace.read_text()
        if not SET_PARENT.search(text) or not SET_MODAL.search(text):
            raise SystemExit(f"FAIL modal: no set_parent_of and set_modal in {trace}")
        print("PASS modal: the dialog's parent was set and the dialog made modal")

        a.send("close")
        a.expect("closed", "revocation")
        b.expect("unparented", "revocation")
        b.quiet("closed", "revocation")
        if b.process.poll() is not None:
            raise SystemExit("FAIL revocation: B exited")
        b.send("close")
        b.expect("closed", "revocation")
        print(
            "PASS revocation: A's window closed, B's dialog told and kept open until closed"
        )

        b.send("dialog " + "a" * 257)
        refused = b.expect("error ", "refusal", refused=("drawn",))
        if "257 bytes" not in refused:
            raise SystemExit(f"FAIL refusal: {refused!r} names no length")
        b.quiet("drawn", "refusal")
        b.send("quit")
        if b.process.wait(timeout=WAIT) != 0:
            raise SystemExit(f"FAIL refusal: B ended with {b.process.returncode}")
        a.send("quit")
        if a.process.wait(timeout=WAIT) != 0:
            raise SystemExit(f"FAIL refusal: A ended with {a.process.returncode}")
        print(
            "PASS refusal: a handle of 257 bytes opened nothing, and B ran on to its quit"
        )
    finally:
        for client in (a, b):
            if client is not None:
                client.stop()
        compositor.kill()
        compositor.wait()


if __name__ == "__main__":
    main()
