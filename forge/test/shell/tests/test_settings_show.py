import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import settings_show


class ParseTest(unittest.TestCase):
    def test_a_page_alone_or_with_a_step_and_a_command(self):
        self.assertEqual(settings_show.parse(["keyboard"]), ("keyboard", None, []))
        self.assertEqual(
            settings_show.parse(["keyboard", "--do", "refused"]),
            ("keyboard", "refused", []),
        )
        self.assertEqual(
            settings_show.parse(["keyboard", "--do", "recording", "--", "true", "1"]),
            ("keyboard", "recording", ["true", "1"]),
        )
        self.assertEqual(
            settings_show.parse(["about", "--", "true"]), ("about", None, ["true"])
        )

    def test_anything_else_is_refused(self):
        for argv in (
            [],
            ["--do", "recording"],
            ["keyboard", "--do"],
            ["keyboard", "--do", "explode"],
            ["keyboard", "--"],
            ["keyboard", "true"],
        ):
            with self.subTest(argv):
                self.assertIsNone(settings_show.parse(argv))

    def test_the_landing_page_is_shown_with_an_empty_target(self):
        self.assertEqual(settings_show.target("landing"), "")
        self.assertEqual(settings_show.target("mouse"), "mouse")


if __name__ == "__main__":
    unittest.main()


class Node:
    """An accessible of a fake tree: a role, a name and children."""

    def __init__(self, role, name, *kids):
        self.role, self.name, self.kids = role, name, kids

    def get_role_name(self):
        return self.role

    def get_name(self):
        return self.name

    def get_child_count(self):
        return len(self.kids)

    def get_child_at_index(self, index):
        return self.kids[index]


class RefusalTest(unittest.TestCase):
    def test_the_refusal_is_found_in_every_catalog_of_the_cases(self):
        for text in (
            "Super+j is used by Focus down",
            "Super+j wird von Focus down verwendet",
            "‮Super+j is used by Focus down‬",
        ):
            page = Node("frame", "Settings", Node("button", "Super+j"), Node("label", text))
            self.assertEqual(settings_show.named(page, settings_show.REFUSAL).name, text)

    def test_the_binding_s_own_keys_are_no_refusal(self):
        page = Node("frame", "Settings", Node("button", "Super+j"), Node("label", "Focus down"))
        self.assertIsNone(settings_show.named(page, settings_show.REFUSAL))
