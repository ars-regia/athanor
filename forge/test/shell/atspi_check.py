#!/usr/bin/python3
"""atspi_check.py <application-name> <minimum-interactive>

doc_shell.md, SH13: "every interactive widget exposes a role and a name in the AT-SPI
tree". Walks the tree of one application on the accessibility bus and fails when a
showing interactive widget has no name, or when fewer interactive widgets than expected
are found, which is what an empty or missing tree looks like. With ATSPI_REQUIRED_NAME
set, a showing node must carry that name: the greeter's seal says its badge so (section 7,
item 3). An environment variable, because scene.sh splits RIG_HOLD on spaces.
With ATSPI_TRANSCRIPT set, the tree is also written there as JSON, every node with its role,
name, description, states and value, for atspi_compare.py (doc_own_stack.md, OS8); the
application's node also names its toolkit and version ("GTK 4.24.1").
AX17 (doc_accessibility.md): every showing interactive widget has extents inside its window,
unless it lies wholly outside the viewport of the scroll panes that hold it: GTK 4 keeps a control
scrolled out of view showing, at extents no viewport clips. Of one across the viewport's edge, the
part inside the viewport is held inside its window. A pane is any node with the role `scroll
pane`, which GTK 4.24 gives a scrolled window only: a notebook's or a stack's page is a `panel`.
A menu starts a viewport of its own.
A password field gives out only the invisible character over Text.GetText and
Text.GetStringAtOffset (AX4); with ATSPI_RING set, the focused control's ring has a contrast of
3:1 (AX8, ring_check.py), and ATSPI_HIGH_CONTRAST=1 reads it 3 px wide. The variants of
`rig.sh atspi <surface> --matrix` set the appearance and the text scale, not this script.
"""
import json
import os
import sys
import time

# at-spi2-core 2.58 (the rig's) names ROLE_BUTTON "button"; older releases said "push button".
INTERACTIVE = {"button", "push button", "toggle button", "check box", "radio button", "password text", "entry",
               "text", "combo box", "slider", "spin button", "link", "menu item", "check menu item",
               "radio menu item", "switch"}


INVISIBLE = "\u25cf"


def password_problems(nodes):
    """nodes: [(role, name, texts)], `texts` what Text.GetText and Text.GetStringAtOffset returned.
    A password field gives out only the invisible character (AX4); the text is never quoted."""
    return [f"the password field {name!r} returns more than the invisible character over AT-SPI"
            for role, name, texts in nodes
            if role == "password text" and any(set(text) - {INVISIBLE} for text in texts)]


def problems(nodes, expected, required=(), window=None):
    """nodes: [(role, name, showing)], or (role, name, showing, (x, y, width, height)) with the
    extents in the window's coordinates, or that and the node's own top-level window,
    (x, y, width, height), and the viewport of the scroll panes that hold it or None, as
    with_extents() gives. A showing interactive node with extents must lie inside its own window,
    else inside `window`, unless it lies wholly outside its viewport; of one across the viewport's
    edge, its part inside the viewport must (doc_accessibility.md, AX17)."""
    extents = {index: node[3] for index, node in enumerate(nodes) if len(node) > 3}
    windows = {index: node[4] for index, node in enumerate(nodes) if len(node) > 4}
    viewports = {index: node[5] for index, node in enumerate(nodes) if len(node) > 5 and node[5] is not None}
    nodes = [node[:3] for node in nodes]
    found = [f"no showing node is named {name!r}" for name in required
             if not any(showing and node_name == name for _, node_name, showing in nodes)]
    interactive = [(role, name) for role, name, showing in nodes if showing and role in INTERACTIVE]
    for role, name in interactive:
        if not name.strip():
            found.append(f"a showing '{role}' has no accessible name")
    for index, (role, name, showing) in enumerate(nodes):
        own = windows.get(index, window)
        if role == "menu" and showing and index in extents and own is not None:
            # A popover menu hangs out of its window, so it is not held inside it, but it opens
            # from it: its extent touches the window, and a bogus extent far away does not.
            wx, wy, ww, wh = own
            x, y, w, h = extents[index]
            if w > 0 and h > 0 and (x > wx + ww or x + w < wx or y > wy + wh or y + h < wy):
                found.append(f"the showing 'menu' {name!r} at {(x, y, w, h)} is away from its window {own}")
        if not (showing and role in INTERACTIVE and index in extents and own is not None):
            continue
        box = extents[index]
        if index in viewports and box[2] > 0 and box[3] > 0:
            if scrolled_out(box, viewports[index]):
                continue
            box = intersect(box, viewports[index])
        wx, wy, ww, wh = own
        x, y, w, h = box
        if w <= 0 or h <= 0:
            found.append(f"the showing '{role}' {name!r} has no extents")
        elif x < wx or y < wy or x + w > wx + ww or y + h > wy + wh:
            found.append(f"the showing '{role}' {name!r} at {(x, y, w, h)} is outside its window {own}")
    if len(interactive) < expected:
        found.append(f"{len(interactive)} interactive widget(s) in the tree, expected at least {expected}: "
                     f"the accessibility tree is missing or incomplete")
    return found


def children(accessible):
    """The live children of `accessible`. A child that goes away between the count and the
    lookup reads as None and is skipped: a tree that changes during a walk is expected, and a
    poll sees the next state on its next pass."""
    for index in range(accessible.get_child_count()):
        child = accessible.get_child_at_index(index)
        if child is not None:
            yield child


# How many times a walk of the tree starts again from the root after a node vanished in it.
WALK_TRIES = 5


def vanished(err):
    """Whether `err` is AT-SPI's answer for a node the application destroyed, as a Sal
    surface does when it builds a popover again: the tree changed under the walk. The answer
    is "Unknown object ...", or the node's own object path when AccessKit no longer exports it."""
    message = str(getattr(err, "message", ""))
    return getattr(err, "domain", None) == "atspi_error" and (
        message.startswith("Unknown object") or message.startswith("/org/a11y/atspi/accessible/")
    )


def afresh(read):
    """Returns `read()`, a walk of the tree from the application's root. A node destroyed
    mid-walk starts it again from the root, up to WALK_TRIES times, 0.2 s apart; past that,
    or on any other error, the last error is raised."""
    for attempt in range(1, WALK_TRIES + 1):
        try:
            return read()
        except Exception as err:
            if not vanished(err) or attempt == WALK_TRIES:
                raise
        time.sleep(0.2)


def collect(root, keep):
    """The nodes under `root`, itself included, for which `keep(node)` is true, in tree
    order. Read afresh: a node destroyed mid-walk, by `keep` or by the descent, starts it
    again from `root`."""

    def once():
        found = []

        def visit(node):
            if keep(node):
                found.append(node)
            for child in children(node):
                visit(child)

        visit(root)
        return found

    return afresh(once)


def walk(accessible, Atspi):
    """Every node under `accessible` as (role, name, showing, depth), read afresh: a node
    destroyed mid-walk starts the walk again from `accessible`."""
    return afresh(lambda: walk_once(accessible, Atspi))


def walk_once(accessible, Atspi, depth=0, out=None):
    out = [] if out is None else out
    states = accessible.get_state_set()
    out.append((accessible.get_role_name(), accessible.get_name() or "", states.contains(Atspi.StateType.SHOWING), depth))
    for child in children(accessible):
        walk_once(child, Atspi, depth + 1, out)
    return out


def value_of(accessible, Atspi):
    """What a screen reader reads as the node's value: a number, or the text of an entry."""
    if accessible.get_value_iface() is not None:
        return str(Atspi.Value.get_current_value(accessible))
    if accessible.get_editable_text_iface() is not None:
        return Atspi.Text.get_text(accessible, 0, Atspi.Text.get_character_count(accessible))
    return ""


def transcript(accessible, Atspi, depth=0, out=None):
    """Every node, depth first: its role, name, description, sorted state names and value."""
    out = [] if out is None else out
    states = sorted(state.value_nick for state in accessible.get_state_set().get_states())
    node = {"depth": depth, "role": accessible.get_role_name(), "name": accessible.get_name() or "",
            "description": accessible.get_description() or "", "states": states, "value": value_of(accessible, Atspi)}
    if depth == 0 and accessible.get_toolkit_name():
        # The toolkit and version the tree was read from, so a reference names its GTK
        # (atspi_compare.toolkit_mismatch).
        node["toolkit"] = f"{accessible.get_toolkit_name()} {accessible.get_toolkit_version() or ''}".strip()
    out.append(node)
    for child in children(accessible):
        transcript(child, Atspi, depth + 1, out)
    return out


def extents_of(accessible, Atspi):
    """(x, y, width, height) in the window's coordinates, or None for a node that is no component."""
    if accessible.get_component_iface() is None:
        return None
    rect = Atspi.Component.get_extents(accessible, Atspi.CoordType.WINDOW)
    return (rect.x, rect.y, rect.width, rect.height)


# GTK's scrolled window; a node in it may lie out of view, below or above its viewport.
SCROLL_PANE = "scroll pane"


def scrolled_out(extents, viewport):
    """Whether `extents` share no area with `viewport`, both (x, y, width, height)."""
    x, y, w, h = extents
    vx, vy, vw, vh = viewport
    return vw <= 0 or vh <= 0 or x + w <= vx or x >= vx + vw or y + h <= vy or y >= vy + vh


def intersect(a, b):
    """The area two (x, y, width, height) boxes share, of no width or height when none."""
    x, y = max(a[0], b[0]), max(a[1], b[1])
    return (x, y, max(0, min(a[0] + a[2], b[0] + b[2]) - x), max(0, min(a[1] + a[3], b[1] + b[3]) - y))


def with_extents(accessible, Atspi, out=None, window=None, depth=0, viewport=None):
    """[(role, name, showing, extents, window, viewport)] depth first, as walk() orders them:
    `window` is the node's own top-level window, a child of the application, at the origin of its
    own coordinates, since a popup is a window of its own with extents in its own coordinates; a
    menu's entries are in the menu's. `viewport` is what the scroll panes above the node show of
    that window, None outside any. The application's node has neither."""
    out = [] if out is None else out
    showing = accessible.get_state_set().contains(Atspi.StateType.SHOWING)
    extents = extents_of(accessible, Atspi) or (0, 0, 0, 0)
    if depth == 1:
        window, viewport = (0, 0, extents[2], extents[3]), None
    node = (accessible.get_role_name(), accessible.get_name() or "", showing, extents)
    out.append(node if window is None else node + (window, viewport))
    if depth > 1 and node[0] == "menu" and extents[2] > 0 and extents[3] > 0:
        # GTK 4.24's popover menu is a node of the window's own tree, drawn in a surface that
        # hangs out of the window: its entries lie inside the menu, not inside the window, nor
        # inside a scroll pane it opens from.
        window, viewport = extents, None
    if depth > 1 and node[0] == SCROLL_PANE and extents[2] > 0 and extents[3] > 0:
        viewport = extents if viewport is None else intersect(viewport, extents)
    for child in children(accessible):
        with_extents(child, Atspi, out, window, depth + 1, viewport)
    return out


def password_texts(accessible, Atspi):
    """What a reader gets from every password field: GetText and GetStringAtOffset, after a probe
    is set as its content, so that an empty field does not pass for lack of anything to leak."""
    nodes = []
    if accessible.get_role_name() == "password text":
        editable = accessible.get_editable_text_iface() is not None
        if editable:
            Atspi.EditableText.set_text_contents(accessible, "probe-not-a-secret")
        count = Atspi.Text.get_character_count(accessible)
        texts = [Atspi.Text.get_text(accessible, 0, count)]
        for granularity in (Atspi.TextGranularity.CHAR, Atspi.TextGranularity.WORD, Atspi.TextGranularity.LINE):
            texts.append(Atspi.Text.get_string_at_offset(accessible, 0, granularity).content)
        nodes.append((accessible.get_role_name(), accessible.get_name() or "", texts))
    for child in children(accessible):
        nodes.extend(password_texts(child, Atspi))
    return nodes


def focused_extents(accessible, Atspi):
    """The focused node's box in the capture, or None. Read in the window's coordinates, as on
    Wayland GTK reports every screen origin as (0, 0), so the surface must cover the output.
    GTK also leaves the parent's border and padding out of a node's position: the node is taken
    to fill its parent's content box, with that inset on every side, which holds for the
    launcher's field in its card, the only scene that asks."""
    if accessible.get_state_set().contains(Atspi.StateType.FOCUSED) and accessible.get_component_iface() is not None:
        x, y, width, height = extents_of(accessible, Atspi)
        parent = accessible.get_parent()
        outer = parent and extents_of(parent, Atspi)
        inset = (outer[2] - width) // 2 if outer else 0
        return (x + inset, y + inset, width, height)
    for child in children(accessible):
        box = focused_extents(child, Atspi)
        if box:
            return box
    return None


def find_application(Atspi, name, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        desktop = Atspi.get_desktop(0)
        found = afresh(lambda: next((app for app in children(desktop) if app.get_name() == name), None))
        if found is not None:
            return found
        time.sleep(0.5)
    return None


def ring_problems(box, capture_png, high_contrast=False):
    """AX8: the ring around the focused control at `box`. Asked for in a scene where no control
    holds the focus, the ring is unchecked, and that is a failure, not a pass."""
    import ring_check

    if box is None:
        return ["the scene has no focused control, so the ring is unchecked"]
    return ring_check.problems(capture_png(), box, high_contrast)


def ring_note(box, asked):
    """What the walk says about the ring when none was asked for: derived from the tree, so a
    scene that focuses a control is not reported as one that does not."""
    if asked:
        return None
    if box is None:
        return "ring: not checked, no focused control"
    return "ring: not checked, not asked for in this scene"


def ring_of(app, Atspi):
    from input_method_check import capture

    return ring_problems(focused_extents(app, Atspi), lambda: capture("atspi-ring"),
                         os.environ.get("ATSPI_HIGH_CONTRAST") == "1")


def main(argv):
    if len(argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    app = find_application(Atspi, argv[0])
    if app is None:
        print(f"no application named {argv[0]!r} on the accessibility bus", file=sys.stderr)
        return 1
    tree = walk(app, Atspi)
    for role, name, showing, depth in tree:
        print(f"{'  ' * depth}{role}: {name!r}{'' if showing else ' (hidden)'}")
    found = problems(with_extents(app, Atspi), int(argv[1]),
                     [name for name in [os.environ.get("ATSPI_REQUIRED_NAME", "")] if name])
    path = os.environ.get("ATSPI_TRANSCRIPT", "")
    if path:
        with open(path, "w", encoding="utf-8") as file:
            json.dump(transcript(app, Atspi), file, ensure_ascii=False, indent=1)
            file.write("\n")
    # Last: the password check sets a probe in the field, which the transcript must not hold.
    found += password_problems(password_texts(app, Atspi))
    if os.environ.get("ATSPI_RING"):
        found += ring_of(app, Atspi)
    else:
        print(ring_note(focused_extents(app, Atspi), False))
    for line in found:
        print(f"FAIL {line}", file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
