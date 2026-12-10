#!/usr/bin/python3
"""lock_session.py - athanor-lock locked, held for a capture (doc_lock_and_prompts.md, LP6).

The client of the lock's scenes, `rig.sh surface lock` and `rig.sh atspi lock`: Sulphur nested in
sway's window (RIG_NESTED=1), since Sulphur refuses every capture of its own while the session is
locked (capture.rs) and sway captures the window. It serves lock_e2e.py's fake logind, starts the
lock as its unit, has logind ask for the lock and waits until the compositor confirms it and the
lock surface is live; then it holds until the scene ends. No update service answers on the bus,
so the seal shows Not verified yet; rig.sh names the account Ada Lovelace (`lock_account`).
NetworkManager and UPower are lock_e2e.py's mocks, so the status shows Battery 72% and
Connected. With RIG_LOCK_MENU=1 it opens the accessibility menu with Super+Alt+A, pressed on
sway's keyboard, before it holds.
"""

import os
import sys
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from lock_e2e import (
    CODES,
    LEFT_ALT,
    LEFT_META,
    Fixtures,
    Logind,
    live,
    locks,
    note,
    start_lock,
    strokes,
    until,
)


def main():
    tag = os.environ.get("RIG_TAG", "lock")
    logind = Logind()
    fixtures = Fixtures()
    lock = start_lock(f"/out/{tag}.trace")
    try:
        until(
            "the lock did not take the sleep inhibitor",
            lambda: logind.called("Inhibit"),
        )
        logind.lock()
        until(
            "the compositor did not confirm the lock",
            lambda: locks(f"/out/{tag}.trace") == 1,
        )
        until("no lock surface is live", lambda: live(f"/out/{tag}.trace"))
        if os.environ.get("RIG_LOCK_MENU") == "1":
            strokes([[LEFT_META, LEFT_ALT, CODES["a"]]])
            note("Super+Alt+A pressed: the menu opens")
        note("locked: held for the capture")
        threading.Event().wait()
    finally:
        lock.terminate()
        lock.wait(10)
        fixtures.stop()


if __name__ == "__main__":
    sys.exit(main())
