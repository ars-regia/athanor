#!/usr/bin/python3
"""orca_lock.py <transcript> - Orca's speech on the locked screen (doc_lock_and_prompts.md, LP6;
doc_accessibility.md, AX13). Run by `rig.sh orca lock [it]` as RIG_HOLD, nested in sway as
`rig.sh surface lock` is: the lock has no GTK twin for orca_compare.py, so the transcript is
checked here, against the names the lock itself gives on the accessibility bus.

It serves lock_e2e.py's fake logind, starts the lock as its unit, has logind ask for the lock
and starts Orca (orca_walk.py). Sulphur reads no virtual keyboard while locked, so the keys are
pressed on sway's (lock_e2e.py, `strokes`): Tab to the chip and Space, which switches to the
second of the seeded layouts; Super+Alt+A, which opens the menu on its first row, Tab through
the other three rows and Escape; then Shift+Tab to the field and the password's letters, without Return.

The transcript must hold "Screen locked", the field's name, the chip's name with the layout,
the layout after the switch, and each row of the menu; and no utterance may be one of the
password's characters, nor hold the password.
"""

import gettext
import os
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import orca_walk
from atspi_check import collect
from lock_e2e import (
    CODES,
    ESCAPE,
    LEFT_ALT,
    LEFT_META,
    LEFT_SHIFT,
    PASSWORD,
    SPACE,
    TAB,
    Logind,
    fail,
    lock_app,
    locks,
    note,
    start_lock,
    strokes,
    until,
)


def translations():
    catalog = os.environ.get("ATHANOR_I18N_CATALOG")
    if not catalog:
        return gettext.NullTranslations()
    with open(catalog, "rb") as mo:
        return gettext.GNUTranslations(mo)


def named(app, name):
    return collect(app, lambda node: node.get_name() == name)


def steps(tr, seen):
    """The walk, once Orca presents the lock; returns why it failed, or None."""
    Atspi, app = lock_app()
    chip_name = tr("Change keyboard layout")

    def chip():
        found = named(app, chip_name)
        return found[0].get_description() if found else None

    until("the chip is not a button named Change keyboard layout", chip)
    seen["layouts"] = [chip()]
    fields = collect(app, lambda node: node.get_role_name() == "password text")
    seen["field"] = fields[0].get_name() if fields else ""
    strokes([[TAB]])
    # Orca reads the chip after the focus event: a switch before that hides the first layout.
    time.sleep(orca_walk.PAUSE)
    strokes([[SPACE]])
    until(
        "the chip did not switch the layout",
        lambda: chip() not in (None, *seen["layouts"]),
    )
    seen["layouts"].append(chip())
    time.sleep(orca_walk.PAUSE)
    strokes([[LEFT_META, LEFT_ALT, CODES["a"]]])
    time.sleep(orca_walk.PAUSE)
    strokes([[TAB], [TAB], [TAB], [ESCAPE]])
    time.sleep(orca_walk.PAUSE)
    # Escape gave the focus back to the chip, which opened the menu: the field is before it.
    strokes([[LEFT_SHIFT, TAB]])
    time.sleep(orca_walk.PAUSE)
    strokes([[CODES[char]] for char in PASSWORD])
    time.sleep(orca_walk.PAUSE)
    return None


def main(argv):
    if len(argv) != 1:
        print(__doc__, file=sys.stderr)
        return 2
    transcript = Path(argv[0])
    log = transcript.with_suffix(transcript.suffix + ".log")
    log.unlink(missing_ok=True)
    tr = translations().gettext
    logind = Logind()
    trace = f"{transcript}.trace"
    lock = start_lock(trace)
    seen = {}
    try:
        until(
            "the lock did not take the sleep inhibitor",
            lambda: logind.called("Inhibit"),
        )
        logind.lock()
        until("the compositor did not confirm the lock", lambda: locks(trace) == 1)
        with open(transcript.with_suffix(transcript.suffix + ".stderr"), "w") as stderr:
            orca = subprocess.Popen(
                orca_walk.orca_command(log), stdout=stderr, stderr=stderr
            )
            try:
                error = orca_walk.walk(orca, [], lambda: steps(tr, seen))
            finally:
                if orca.poll() is None:
                    orca.kill()
                    orca.wait()
        if error:
            fail(error)
    finally:
        lock.terminate()
        lock.wait(10)
    spoken = orca_walk.utterances(log.read_text(errors="replace"))
    transcript.write_text("".join(f"{line}\n" for line in spoken))
    text = "\n".join(spoken)
    wanted = [
        tr("Screen locked"),
        seen["field"],
        tr("Change keyboard layout"),
        *seen["layouts"],
        tr("Screen reader"),
        tr("Large text"),
        tr("High contrast"),
        tr("Magnifier"),
    ]
    missing = [want for want in wanted if not want or want not in text]
    leaked = [line for line in spoken if (len(line.strip()) == 1 and line.strip() in PASSWORD) or PASSWORD in line]
    if missing or leaked:
        fail(f"Orca's transcript lacks {missing} or speaks the password: {leaked}")
    note(
        f"Orca spoke {len(spoken)} utterance(s), all the lock's names, and no password"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
