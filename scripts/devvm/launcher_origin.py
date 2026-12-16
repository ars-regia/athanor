"""launcher_origin.py: run in the guest's session by launcher-acceptance.sh (stage hotplug), as
`python3 - < launcher_origin.py`.

Prints the screen position `X Y` of the first athanor-launcher window that is showing and has
a child: where the compositor put the launcher's surface, which tells the output it is on
(the surface spans its output). Prints nothing when no such window exists. Exits 0.
"""

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib  # noqa: E402

desktop = Atspi.get_desktop(0)
for index in range(desktop.get_child_count()):
    app = desktop.get_child_at_index(index)
    if app is None or app.get_name() != "athanor-launcher":
        continue
    for at in range(app.get_child_count()):
        window = app.get_child_at_index(at)
        try:
            if (
                window is not None
                and window.get_state_set().contains(Atspi.StateType.SHOWING)
                and window.get_child_count() > 0
            ):
                extents = window.get_extents(Atspi.CoordType.SCREEN)
                print(extents.x, extents.y)
                raise SystemExit(0)
        except GLib.Error:
            continue
