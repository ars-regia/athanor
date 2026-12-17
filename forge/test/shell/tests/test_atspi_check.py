"""Unit tests of the pure part of forge/test/shell/atspi_check.py
(python3 -B -m unittest discover -s forge/test/shell/tests -v)."""

import sys
import unittest
import unittest.mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import atspi_check as check

NAMED = [("push button", "Sign in", True), ("password text", "Password for Ermete", True),
         ("toggle button", "High contrast", True), ("label", "", True)]


class ProblemsTest(unittest.TestCase):
    def test_named_controls_pass(self):
        self.assertEqual(check.problems(NAMED, 3), [])

    def test_an_unnamed_control_is_reported_with_its_role(self):
        found = check.problems(NAMED + [("push button", " ", True)], 3)
        self.assertEqual(len(found), 1)
        self.assertIn("push button", found[0])

    def test_the_current_button_role_name_is_interactive(self):
        found = check.problems(NAMED + [("button", "", True)], 3)
        self.assertEqual(len(found), 1)
        self.assertIn("'button'", found[0])

    def test_a_hidden_control_is_not_required_to_have_a_name(self):
        self.assertEqual(check.problems(NAMED + [("push button", "", False)], 3), [])

    def test_a_required_name_must_be_on_a_showing_node(self):
        self.assertEqual(check.problems(NAMED, 3, ["High contrast"]), [])
        found = check.problems(NAMED + [("label", "System image verified", False)], 3, ["System image verified"])
        self.assertEqual(found, ["no showing node is named 'System image verified'"])

    def test_too_few_controls_means_the_tree_was_not_there(self):
        found = check.problems([("label", "x", True)], 6)
        self.assertEqual(len(found), 1)
        self.assertIn("0 interactive", found[0])


WINDOW = (0, 0, 400, 300)


class ExtentsTest(unittest.TestCase):
    def test_a_control_inside_its_window_passes(self):
        nodes = NAMED[:1] + [("push button", "Edge", True, (350, 250, 50, 50))]
        self.assertEqual(check.problems(nodes, 2, window=WINDOW), [])

    def test_a_control_outside_its_window_is_a_problem(self):
        found = check.problems([("push button", "Sign in", True, (390, 10, 50, 20))], 1, window=WINDOW)
        self.assertEqual(len(found), 1)
        self.assertIn("'Sign in'", found[0])
        self.assertIn("outside", found[0])

    def test_a_control_with_zero_extents_is_a_problem(self):
        found = check.problems([("push button", "Sign in", True, (10, 10, 0, 20))], 1, window=WINDOW)
        self.assertEqual(len(found), 1)
        self.assertIn("no extents", found[0])

    def test_extents_are_not_checked_without_a_window(self):
        self.assertEqual(check.problems([("push button", "Sign in", True, (0, 0, 0, 0))], 1), [])

    def test_a_hidden_control_has_no_extents_to_check(self):
        self.assertEqual(check.problems([("push button", "Sign in", False, (0, 0, 0, 0))], 0, window=WINDOW), [])

    def test_each_control_is_checked_against_its_own_top_level_window(self):
        # A bar 56 px high and its popup, a window of its own: a button low in the popup is
        # inside it, and one below the bar's edge is outside the bar, however tall the popup.
        bar = Fake("frame", (0, 0, 1280, 56), [Fake("button", (0, 50, 34, 32), name="Low")])
        popup = Fake("window", (0, 0, 300, 350), [Fake("button", (10, 300, 34, 32), name="Next month")])
        found = check.problems(check.with_extents(Fake("application", (0, 0, 0, 0), [bar, popup]), FakeAtspi), 2)
        self.assertEqual(found, ["the showing 'button' 'Low' at (0, 50, 34, 32) is outside its window (0, 0, 1280, 56)"])

    def test_a_popover_menu_hanging_out_of_the_window_holds_its_entries(self):
        # GTK 4.24 keeps the popover's menu in the window's tree, below the window's edge.
        entry = Fake("menu item", (405, 228, 168, 30), name="New window")
        outside = Fake("menu item", (405, 500, 168, 30), name="Far")
        menu = Fake("menu", (400, 220, 180, 220), [entry, outside])
        frame = Fake("frame", (0, 0, 985, 225), [Fake("button", (10, 10, 80, 30), [menu], "Open a menu")])
        found = check.problems(check.with_extents(Fake("application", (0, 0, 0, 0), [frame]), FakeAtspi), 2)
        self.assertEqual(found, ["the showing 'menu item' 'Far' at (405, 500, 168, 30) is outside its window (400, 220, 180, 220)"])

    def test_a_menu_away_from_its_window_is_a_problem_however_its_entries_fit(self):
        entry = Fake("menu item", (5005, 5008, 168, 30), name="New window")
        menu = Fake("menu", (5000, 5000, 180, 220), [entry])
        frame = Fake("frame", (0, 0, 985, 225), [Fake("button", (10, 10, 80, 30), [menu], "Open a menu")])
        found = check.problems(check.with_extents(Fake("application", (0, 0, 0, 0), [frame]), FakeAtspi), 2)
        self.assertEqual(
            found, ["the showing 'menu' '' at (5000, 5000, 180, 220) is away from its window (0, 0, 985, 225)"]
        )

    def test_a_menu_sharing_an_edge_with_its_window_touches_it_and_one_pixel_off_does_not(self):
        # The window is (0, 0, 985, 225) and the menu 180 by 220: flush on each side, then 1 px away.
        for x, y, touches in [
            (985, 10, True), (-180, 10, True), (10, 225, True), (10, -220, True),
            (986, 10, False), (-181, 10, False), (10, 226, False), (10, -221, False),
        ]:
            menu = Fake("menu", (x, y, 180, 220), [Fake("menu item", (x, y, 168, 30), name="New window")])
            frame = Fake("frame", (0, 0, 985, 225), [Fake("button", (10, 10, 80, 30), [menu], "Open a menu")])
            found = check.problems(check.with_extents(Fake("application", (0, 0, 0, 0), [frame]), FakeAtspi), 2)
            self.assertEqual(found == [], touches, (x, y, found))

    # A page 560 px high whose scroll pane shows (0, 40, 1020, 500): GTK 4 keeps the rows below it
    # showing, at extents past the window's edge.
    def page(self, *nodes, pane=(0, 40, 1020, 500)):
        group = Fake("panel", (0, 40, 1020, 900), list(nodes), "Typing")
        frame = Fake("frame", (0, 0, 1020, 560), [Fake("scroll pane", pane, [group])])
        return check.problems(check.with_extents(Fake("application", (0, 0, 0, 0), [frame]), FakeAtspi), 1)

    def test_a_control_scrolled_out_of_its_viewport_passes(self):
        self.assertEqual(self.page(Fake("toggle button", (514, 596, 488, 42), name="Sticky keys")), [])

    def test_a_control_in_the_viewport_but_outside_the_window_is_a_problem(self):
        # The pane's own extents run past the window: its viewport does not excuse the window.
        found = self.page(Fake("toggle button", (514, 600, 488, 42), name="Sticky keys"),
                          pane=(0, 280, 1020, 500))
        self.assertEqual(
            found, ["the showing 'toggle button' 'Sticky keys' at (514, 600, 488, 42) is outside its window (0, 0, 1020, 560)"]
        )

    def test_a_control_across_the_viewport_edge_is_judged_by_its_part_in_view(self):
        self.assertEqual(self.page(Fake("toggle button", (514, 520, 488, 42), name="On-screen keyboard")), [])

    def test_the_part_in_view_of_a_control_across_the_edge_is_held_inside_its_window(self):
        # The pane runs past the window: the part in view below the window's edge still fails.
        found = self.page(Fake("toggle button", (514, 540, 488, 42), name="On-screen keyboard"),
                          pane=(0, 280, 1020, 300))
        self.assertEqual(
            found, ["the showing 'toggle button' 'On-screen keyboard' at (514, 540, 488, 40) is outside its window (0, 0, 1020, 560)"]
        )

    def test_a_control_outside_the_window_in_no_scroll_pane_is_a_problem(self):
        frame = Fake("frame", (0, 0, 1020, 560), [Fake("panel", (0, 40, 1020, 900),
                                                       [Fake("toggle button", (514, 596, 488, 42), name="Sticky keys")])])
        found = check.problems(check.with_extents(Fake("application", (0, 0, 0, 0), [frame]), FakeAtspi), 1)
        self.assertEqual(len(found), 1)
        self.assertIn("outside its window", found[0])

    def test_a_scroll_pane_of_no_size_shows_no_viewport(self):
        found = self.page(Fake("toggle button", (514, 596, 488, 42), name="Sticky keys"), pane=(0, 40, 0, 0))
        self.assertEqual(len(found), 1)

    def test_a_scroll_pane_scrolled_out_of_another_holds_nothing_in_view(self):
        inner = Fake("scroll pane", (0, 600, 1020, 200), [Fake("toggle button", (514, 620, 488, 42), name="Deep")])
        self.assertEqual(self.page(inner), [])

    def test_a_menu_opened_from_a_scroll_pane_holds_its_entries_whatever_the_viewport(self):
        # The menu hangs below the pane, out of its viewport: its entries are held inside the menu.
        menu = Fake("menu", (500, 545, 180, 220), [Fake("menu item", (505, 800, 168, 30), name="Far")])
        found = self.page(Fake("combo box", (514, 500, 240, 40), [menu], "Cursor size"))
        self.assertEqual(found, ["the showing 'menu item' 'Far' at (505, 800, 168, 30) is outside its window (500, 545, 180, 220)"])


class Fake:
    """An accessible of the AT-SPI calls with_extents() makes."""

    def __init__(self, role, extents, children=(), name=""):
        self.role, self.extents, self.children, self.name = role, extents, list(children), name

    def get_state_set(self):
        return self

    def contains(self, _state):
        return True

    def get_role_name(self):
        return self.role

    def get_name(self):
        return self.name

    def get_component_iface(self):
        return self

    def get_child_count(self):
        return len(self.children)

    def get_child_at_index(self, index):
        return self.children[index]


class FakeAtspi:
    class StateType:
        SHOWING = "showing"

    class CoordType:
        WINDOW = "window"

    class Component:
        @staticmethod
        def get_extents(accessible, _coord):
            x, y, width, height = accessible.extents
            return type("Rect", (), {"x": x, "y": y, "width": width, "height": height})


class PasswordTest(unittest.TestCase):
    DOTS = "\u25cf\u25cf\u25cf\u25cf"

    def test_only_the_invisible_character_passes(self):
        nodes = [("password text", "Password for Ermete", [self.DOTS, "\u25cf"]), ("entry", "Search", ["anything"])]
        self.assertEqual(check.password_problems(nodes), [])

    def test_a_password_field_that_returns_its_text_is_a_problem(self):
        found = check.password_problems([("password text", "Password for Ermete", ["hunter2", self.DOTS])])
        self.assertEqual(len(found), 1)
        self.assertIn("Password for Ermete", found[0])
        self.assertNotIn("hunter2", found[0])

    def test_an_empty_read_passes(self):
        self.assertEqual(check.password_problems([("password text", "Password", [""])]), [])


class RingTest(unittest.TestCase):
    def test_a_ring_asked_for_with_no_focused_control_fails(self):
        def never_captured():
            raise AssertionError("nothing to capture")

        found = check.ring_problems(None, never_captured)
        self.assertEqual(found, ["the scene has no focused control, so the ring is unchecked"])

    def test_a_walk_without_a_ring_request_says_whether_a_control_held_the_focus(self):
        self.assertEqual(check.ring_note(None, False), "ring: not checked, no focused control")
        self.assertEqual(
            check.ring_note((0, 0, 10, 10), False), "ring: not checked, not asked for in this scene"
        )
        self.assertIsNone(check.ring_note(None, True))


class ChildrenTest(unittest.TestCase):
    class Fake:
        def __init__(self, kids):
            self.kids = kids

        def get_child_count(self):
            return len(self.kids)

        def get_child_at_index(self, index):
            return self.kids[index]

    def test_a_child_gone_between_the_count_and_the_lookup_is_skipped(self):
        self.assertEqual(list(check.children(self.Fake(["a", None, "c"]))), ["a", "c"])

    def test_with_extents_skips_a_gone_window(self):
        app = Fake("application", (0, 0, 0, 0), [Fake("frame", (0, 0, 30, 20)), None])
        self.assertEqual(
            [node[:4] for node in check.with_extents(app, FakeAtspi)],
            [("application", "", True, (0, 0, 0, 0)), ("frame", "", True, (0, 0, 30, 20))],
        )



class Vanished(Exception):
    """A GLib.Error as PyGObject raises it for a node the application destroyed."""
    domain, message = "atspi_error", "Unknown object '/org/a11y/atspi/accessible/2/1'"


class Rebuilt(Fake):
    """A node whose role reads as vanished the first `times` walks: a popover built again."""

    def __init__(self, times, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.times = times

    def get_role_name(self):
        if self.times:
            self.times -= 1
            raise Vanished()
        return self.role


@unittest.mock.patch.object(check.time, "sleep")
class WalkTest(unittest.TestCase):
    def test_a_node_destroyed_mid_walk_walks_again_from_the_root(self, _sleep):
        app = Fake("application", (0, 0, 0, 0), [Rebuilt(2, "button", (0, 0, 1, 1), name="Close")])
        self.assertEqual(check.walk(app, FakeAtspi), [("application", "", True, 0), ("button", "Close", True, 1)])

    def test_a_tree_that_keeps_changing_raises_the_last_error(self, _sleep):
        app = Fake("application", (0, 0, 0, 0), [Rebuilt(check.WALK_TRIES, "button", (0, 0, 1, 1))])
        with self.assertRaises(Vanished):
            check.walk(app, FakeAtspi)

    def test_another_error_is_raised_at_once(self, sleep):
        class Broken(Fake):
            def get_name(self):
                raise RuntimeError("bus gone")

        with self.assertRaises(RuntimeError):
            check.walk(Broken("application", (0, 0, 0, 0)), FakeAtspi)
        sleep.assert_not_called()


@unittest.mock.patch.object(check.time, "sleep")
class CollectTest(unittest.TestCase):
    def app(self, times):
        return Fake("application", (0, 0, 0, 0), [Rebuilt(times, "button", (0, 0, 1, 1), name="Close")])

    def test_a_node_destroyed_mid_walk_collects_again_from_the_root(self, _sleep):
        found = check.collect(self.app(2), lambda node: node.get_role_name() == "button")
        self.assertEqual([node.get_name() for node in found], ["Close"])

    def test_a_tree_that_keeps_changing_raises_not_an_empty_list(self, _sleep):
        with self.assertRaises(Vanished):
            check.collect(self.app(check.WALK_TRIES), lambda node: node.get_role_name() == "button")



class VanishedTest(unittest.TestCase):
    def test_the_answers_for_a_destroyed_node_are_known(self):
        self.assertTrue(check.vanished(Vanished()))
        gone = Vanished()
        gone.message = "/org/a11y/atspi/accessible/0/618970683725476790993420288"
        self.assertTrue(check.vanished(gone))

    def test_another_error_is_not(self):
        other = Vanished()
        other.message = "The method timed out"
        self.assertFalse(check.vanished(other))
        other = Vanished()
        other.domain = "g-dbus-error-quark"
        self.assertFalse(check.vanished(other))


if __name__ == "__main__":
    unittest.main()
